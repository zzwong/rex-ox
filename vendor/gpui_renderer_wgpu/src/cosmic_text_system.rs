// Modified by the rex-ox project; see patches/README.md.

use anyhow::{Context as _, Ok, Result};
use cosmic_text::{
    Attrs, AttrsList, AttrsOwned, Ellipsize, Family, Font as CosmicTextFont,
    FontFeatures as CosmicFontFeatures, FontSystem, ShapeBuffer, ShapeLine, Stretch, Style, Weight,
    fontdb::ID as DatabaseId,
};
use gpui::{
    Bounds, DevicePixels, FallbackFontClass, Font, FontFallbacks, FontFeatures, FontId,
    FontMetrics, FontRun, GlyphId, GlyphOptions, IsZero as _, LineLayout, MissingGlyph,
    MissingGlyphSink, Pixels, PlatformTextSystem, RenderGlyphParams, SUBPIXEL_VARIANTS_X,
    SUBPIXEL_VARIANTS_Y, ShapedGlyph, ShapedRun, SharedString, Size, TextRenderingMode, point, size,
};

use gpui_util::collections::FxHashMap;
use itertools::Itertools;
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::{borrow::Cow, ops::Range, sync::Arc};
use swash::{
    NormalizedCoord,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Image},
    text::{
        Codepoint as _, Script,
        cluster::{CharCluster, Parser, Status, Token},
    },
    zeno::{Format, Vector},
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

#[cfg(target_os = "linux")]
use crate::{bitmap_glyph, colr_glyph, glyph_tile};
#[cfg(target_os = "linux")]
#[path = "emoji_fallback.rs"]
mod emoji_fallback;
#[cfg(target_os = "linux")]
#[path = "glyph_options.rs"]
mod glyph_options;

pub struct CosmicTextSystem(RwLock<CosmicTextSystemState>);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: SharedString,
    features: FontFeatures,
    fallbacks: Option<FontFallbacks>,
}

impl FontKey {
    fn new(family: SharedString, features: FontFeatures, fallbacks: Option<FontFallbacks>) -> Self {
        Self {
            family,
            features,
            fallbacks,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LoadedFontKey {
    database_id: cosmic_text::fontdb::ID,
    font: FontKey,
}

type GlyphEligibility = fn(char) -> bool;

struct CosmicTextSystemState {
    font_system: FontSystem,
    scratch: ShapeBuffer,
    swash_scale_context: ScaleContext,
    pending_glyph_images: FxHashMap<RenderGlyphParams, GlyphRaster>,
    #[cfg(target_os = "linux")]
    emoji_shaper: harfrust::UnicodeBuffer,
    #[cfg(target_os = "linux")]
    emoji_capabilities: FxHashMap<(FontId, u16, u32, bool), bool>,
    /// Faces, layout aliases and raster variants share one ID space.
    loaded_fonts: Vec<FontEntry>,
    loaded_font_ids_by_key: FxHashMap<LoadedFontKey, FontId>,
    fallback_bases: FxHashMap<DatabaseId, FontId>,
    listed_selectors: FxHashMap<DatabaseId, SharedString>,
    listed_originals: FxHashMap<DatabaseId, DatabaseId>,
    /// Caches the `FontId`s associated with a specific family to avoid iterating the font database
    /// for every font face in a family.
    font_ids_by_family_cache: FxHashMap<FontKey, SmallVec<[FontId; 4]>>,
    weight_instances: FxHashMap<(FontId, Weight), FontId>,
    layout_aliases: FxHashMap<(FontId, Weight, GlyphOptions), FontId>,
    #[cfg(target_os = "linux")]
    variants: glyph_options::Variants,
    preferred_ui_family: String,
    system_ui_fallback: Option<String>,
    missing_glyph_sink: Option<Arc<dyn MissingGlyphSink>>,
    pending_missing_glyph_font: Option<(&'static [u8], GlyphEligibility)>,
    missing_glyph_font: Option<(FontId, GlyphEligibility)>,
}

struct GlyphRaster {
    image: Image,
    bounds: Bounds<DevicePixels>,
}

impl GlyphRaster {
    fn new(image: Image, placement: swash::zeno::Placement) -> Self {
        Self {
            image,
            bounds: Bounds {
                origin: point(placement.left.into(), (-placement.top).into()),
                size: size(placement.width.into(), placement.height.into()),
            },
        }
    }
}

impl From<Image> for GlyphRaster {
    fn from(image: Image) -> Self {
        let placement = image.placement;
        Self::new(image, placement)
    }
}

enum FontEntry {
    Drawable(LoadedFont),
    Layout { drawable: FontId, target: Weight, options: GlyphOptions },
    #[cfg(target_os = "linux")]
    Ink { drawable: FontId, ink: glyph_options::Ink },
}

impl FontEntry {
    fn drawable<'a>(&'a self, entries: &'a [Self]) -> &'a LoadedFont {
        match self {
            Self::Drawable(font) => font,
            Self::Layout { drawable, .. } => entries[drawable.0].drawable(entries),
            #[cfg(target_os = "linux")]
            Self::Ink { drawable, .. } => entries[drawable.0].drawable(entries),
        }
    }

    fn options(&self) -> GlyphOptions {
        match self {
            Self::Layout { options, .. } => *options,
            _ => GlyphOptions::default(),
        }
    }
}

#[derive(Clone)]
struct LoadedFont {
    base_id: FontId,
    font: Arc<CosmicTextFont>,
    features: CosmicFontFeatures,
    #[cfg(not(target_os = "linux"))]
    has_color_glyphs: bool,
    #[cfg(target_os = "linux")]
    has_color_tables: bool,
    #[cfg(target_os = "linux")]
    emoji_family: bool,
    /// resolved at load time so `layout_line` shares one chain across faces.
    /// `Arc` keeps clone cheap on the per-run hot path.
    user_fallback_chain: Arc<[ListedFallback]>,
    variable_weight: Option<Weight>,
    coords: SmallVec<[NormalizedCoord; 4]>,
}

struct ListedFallback {
    faces: SmallVec<[ListedFace; 4]>,
}

struct ListedFace {
    id: FontId,
    selector: SharedString,
    stretch: Stretch,
    style: Style,
    nominal_weight: Weight,
    weight_axis: Option<(f32, f32)>,
}

impl ListedFace {
    fn weight(&self, requested: Weight) -> Weight {
        self.weight_axis.map_or(self.nominal_weight, |(min, max)| clamp_weight(requested, min, max))
    }

    fn rank(&self, properties: &FontMatchProperties) -> (u16, u8, u16, u16) {
        let stretch = self.stretch.to_number().abs_diff(properties.stretch.to_number());
        let style = if self.style == properties.fallback_style {
            0
        } else if self.style != Style::Normal && properties.fallback_style != Style::Normal {
            1
        } else {
            2
        };
        let target = properties.fallback_weight;
        (stretch, style, self.weight(target).0.abs_diff(target.0), self.nominal_weight.0.abs_diff(target.0))
    }
}

struct FontMatchProperties {
    primary_family_name: SharedString,
    stretch: Stretch,
    primary_style: Style,
    fallback_style: Style,
    primary_weight: Weight,
    fallback_weight: Weight,
    features: CosmicFontFeatures,
    fallback_chain: Arc<[ListedFallback]>,
}

impl FontMatchProperties {
    fn split_automatic(&self) -> bool {
        self.primary_weight != self.fallback_weight || self.primary_style != self.fallback_style
    }

    fn primary_attributes(&self, font_id: FontId) -> Attrs<'_> {
        self.attributes(font_id, &self.primary_family_name)
            .style(self.primary_style)
            .weight(self.primary_weight)
    }

    fn fallback_attributes<'a>(&'a self, font_id: FontId, family_name: &'a str) -> Attrs<'a> {
        self.attributes(font_id, family_name).style(self.fallback_style).weight(self.fallback_weight)
    }

    fn attributes<'a>(&'a self, font_id: FontId, family_name: &'a str) -> Attrs<'a> {
        Attrs::new()
            .metadata(font_id.0)
            .family(Family::Name(family_name))
            .stretch(self.stretch)
            .font_features(self.features.clone())
    }
}

impl CosmicTextSystem {
    /// Returns the resolved weight and style, which may differ from the request.
    pub fn font_weight_and_style(
        &self,
        font_id: FontId,
    ) -> Result<(gpui::FontWeight, gpui::FontStyle)> {
        let state = self.0.read();
        let font = state.get_loaded_font(font_id).context("invalid font ID")?;
        let face = state
            .font_system
            .db()
            .face(font.font.id())
            .context("font face not found")?;
        let style = match face.style {
            cosmic_text::Style::Normal => gpui::FontStyle::Normal,
            cosmic_text::Style::Italic => gpui::FontStyle::Italic,
            cosmic_text::Style::Oblique => gpui::FontStyle::Oblique,
        };
        let weight = font.variable_weight.unwrap_or(face.weight);
        Ok((gpui::FontWeight(f32::from(weight.0)), style))
    }

    /// Builds reports for unresolved source indices after an outer text system
    /// has applied its own fallback.
    pub fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        self.0
            .read()
            .missing_glyphs(text, font_runs, missing_text_indices)
    }

    pub fn new(preferred_ui_family: &str) -> Self {
        let system = Self::with_system_fonts(preferred_ui_family);
        #[cfg(target_os = "linux")]
        system.0.write().select_system_ui_fallback(fontconfig::STARTUP_BUDGET);
        system
    }

    /// Like [`Self::new`], but waits up to `budget` for Fontconfig.
    #[cfg(target_os = "linux")]
    pub fn new_with_fontconfig_budget(preferred_ui_family: &str, budget: std::time::Duration) -> Self {
        let system = Self::with_system_fonts(preferred_ui_family);
        system.0.write().select_system_ui_fallback(budget);
        system
    }

    fn with_system_fonts(preferred_ui_family: &str) -> Self {
        Self(RwLock::new(CosmicTextSystemState {
            font_system: FontSystem::new(),
            #[cfg(target_os = "linux")]
            variants: Default::default(),
            fallback_bases: FxHashMap::default(),
            listed_selectors: FxHashMap::default(),
            listed_originals: FxHashMap::default(),
            layout_aliases: FxHashMap::default(),
            scratch: ShapeBuffer::default(),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_images: FxHashMap::default(),
            #[cfg(target_os = "linux")]
            emoji_shaper: Default::default(),
            #[cfg(target_os = "linux")]
            emoji_capabilities: FxHashMap::default(),
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: FxHashMap::default(),
            font_ids_by_family_cache: FxHashMap::default(),
            weight_instances: FxHashMap::default(),
            preferred_ui_family: preferred_ui_family.to_owned(),
            system_ui_fallback: None,
            missing_glyph_sink: None,
            pending_missing_glyph_font: None,
            missing_glyph_font: None,
        }))
    }

    pub fn new_without_system_fonts(preferred_ui_family: &str) -> Self {
        let font_system = FontSystem::new_with_locale_and_db(
            "en-US".to_string(),
            cosmic_text::fontdb::Database::new(),
        );

        Self(RwLock::new(CosmicTextSystemState {
            font_system,
            #[cfg(target_os = "linux")]
            variants: Default::default(),
            fallback_bases: FxHashMap::default(),
            listed_selectors: FxHashMap::default(),
            listed_originals: FxHashMap::default(),
            layout_aliases: FxHashMap::default(),
            scratch: ShapeBuffer::default(),
            swash_scale_context: ScaleContext::new(),
            pending_glyph_images: FxHashMap::default(),
            #[cfg(target_os = "linux")]
            emoji_shaper: Default::default(),
            #[cfg(target_os = "linux")]
            emoji_capabilities: FxHashMap::default(),
            loaded_fonts: Vec::new(),
            loaded_font_ids_by_key: FxHashMap::default(),
            font_ids_by_family_cache: FxHashMap::default(),
            weight_instances: FxHashMap::default(),
            preferred_ui_family: preferred_ui_family.to_owned(),
            system_ui_fallback: None,
            missing_glyph_sink: None,
            pending_missing_glyph_font: None,
            missing_glyph_font: None,
        }))
    }
}

impl PlatformTextSystem for CosmicTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.write().add_fonts(fonts)
    }

    fn set_missing_glyph_font(&self, bytes: &'static [u8], eligible: fn(char) -> bool) {
        self.0.write().pending_missing_glyph_font = Some((bytes, eligible));
    }

    fn missing_glyph_font(&self) -> Option<FontId> {
        self.0.read().missing_glyph_font.map(|(id, _)| id)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.write().missing_glyph_sink = sink;
    }

    fn all_font_names(&self) -> Vec<String> {
        let state = self.0.read();
        let mut result = state.font_system.db().faces()
            .filter(|face| !state.listed_originals.contains_key(&face.id))
            .filter_map(|face| face.families.first().map(|family| family.0.clone()))
            .collect_vec();
        result.sort_unstable();
        result.dedup();
        result
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let mut state = self.0.write();
        let key = FontKey::new(
            font.family.clone(),
            font.features.clone(),
            font.fallbacks.clone(),
        );
        let candidates = if let Some(font_ids) = state.font_ids_by_family_cache.get(&key) {
            font_ids.as_slice()
        } else {
            let font_ids =
                state.load_family(&font.family, &font.features, font.fallbacks.as_ref(), false)?;
            state.font_ids_by_family_cache.insert(key.clone(), font_ids);
            state.font_ids_by_family_cache[&key].as_ref()
        };

        let ix = find_best_match(font, candidates, &state)?;
        let base = candidates[ix];
        Ok(state.layout_font_id(base, font.weight))
    }

    #[cfg(target_os = "linux")]
    fn font_with_options(&self, id: FontId, options: GlyphOptions) -> FontId {
        if options == GlyphOptions::default() {
            return id;
        }
        let mut state = self.0.write();
        let drawable = state.drawable_id(id);
        let target = match state.loaded_fonts[id.0] {
            FontEntry::Layout { target, .. } => target,
            _ => state.face_weight(drawable),
        };
        state.layout_alias(drawable, target, options)
    }

    #[cfg(target_os = "linux")]
    fn last_resort_font_id(&self, font: &Font) -> Option<FontId> {
        let with_family = |family: SharedString| {
            let font = Font { family, ..font.clone() };
            self.font_id(&font).ok()
        };
        let families = || self.0.read().families_by_regular_text_use();
        with_family(".SystemUIFont".into())
            .or_else(|| families().into_iter().find_map(|family| with_family(family.into())))
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.write().prewarm_fonts(font_ids);
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let state = self.0.read();
        let font = state.loaded_font(font_id);
        let metrics = font.font.as_swash().metrics(&font.coords);

        FontMetrics {
            units_per_em: metrics.units_per_em as u32,
            ascent: metrics.ascent,
            descent: -metrics.descent,
            line_gap: metrics.leading,
            underline_position: metrics.underline_offset,
            underline_thickness: metrics.stroke_size,
            cap_height: metrics.cap_height,
            x_height: metrics.x_height,
            bounding_box: Bounds {
                origin: point(0.0, 0.0),
                size: size(metrics.max_width, metrics.ascent + metrics.descent),
            },
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let lock = self.0.read();
        let font = lock.loaded_font(font_id);
        let glyph_metrics = font.font.as_swash().glyph_metrics(&font.coords);
        let glyph_id = glyph_id.0 as u16;
        Ok(Bounds {
            origin: point(0.0, 0.0),
            size: size(
                glyph_metrics.advance_width(glyph_id),
                glyph_metrics.advance_height(glyph_id),
            ),
        })
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.0.read().advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.0.write().raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.0.write().rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.0.write().layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        TextRenderingMode::Subpixel
    }
}

impl CosmicTextSystemState {
    fn has_preferred_ui_family(&self) -> bool {
        self.font_system.db().faces().any(|face| {
            face.families
                .iter()
                .any(|(family, _)| *family == self.preferred_ui_family)
        })
    }

    #[cfg(target_os = "linux")]
    fn select_system_ui_fallback(&mut self, budget: std::time::Duration) {
        if self.has_preferred_ui_family() {
            return;
        }

        const BUILT_IN: [&str; 5] = [
            "Adwaita Sans",
            "Cantarell",
            "Noto Sans",
            "DejaVu Sans",
            "Liberation Sans",
        ];
        // `fc-match --all` ranks every face, so use the alias expansion to filter it.
        let [ranked, expanded] = fontconfig::families(budget);
        // Fontconfig ignores case and blanks in family names. Keep the original
        // spelling for fontdb, which looks up the family by its stored name.
        let family_key = |family: &str| {
            family
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let sans_serif: std::collections::HashSet<_> =
            expanded.lines().chain(BUILT_IN).map(family_key).collect();
        let mut seen = std::collections::HashSet::new();
        let mut closest = None;
        for family in ranked.lines().chain(BUILT_IN) {
            if !seen.insert(family) || !sans_serif.contains(&family_key(family)) {
                continue;
            }
            match self.ui_bold_weight(family) {
                Some(Weight::BOLD) => {
                    self.system_ui_fallback = Some(family.to_owned());
                    return;
                }
                Some(_) => {
                    closest.get_or_insert(family);
                }
                None => {}
            }
        }
        // Keep the first qualifying sans-serif when none can draw actual Bold.
        self.system_ui_fallback = closest.map(str::to_owned);
    }

    /// Every installed family, with upright, regular-weight and proportional ones first.
    #[cfg(target_os = "linux")]
    fn families_by_regular_text_use(&self) -> Vec<String> {
        let mut faces = self
            .font_system
            .db()
            .faces()
            .filter(|face| !self.listed_originals.contains_key(&face.id))
            .filter_map(|face| {
                let rank = (
                    face.style != Style::Normal,
                    face.weight.0.abs_diff(Weight::NORMAL.0),
                    face.monospaced,
                );
                Some((rank, &face.families.first()?.0))
            })
            .collect_vec();
        // Directory order varies between machines, so ties go by name.
        faces.sort_unstable();
        faces.into_iter().map(|(_, family)| family).unique().cloned().collect()
    }

    #[cfg(target_os = "linux")]
    fn ui_bold_weight(&mut self, family: &str) -> Option<Weight> {
        let mut font = gpui::font(family.to_owned());
        let candidates = self.load_family(family, &font.features, None, false).ok()?;
        // Fontconfig may report synthetic weights. Require faces or axis instances we can draw.
        let [regular, semibold, bold] =
            [Weight::NORMAL, Weight::SEMIBOLD, Weight::BOLD].map(|weight| {
                font.weight = gpui::FontWeight(weight.0.into());
                let index = find_best_match(&font, &candidates, self).ok()?;
                let id = self.instance_for_weight(candidates[index], weight);
                let loaded = self.loaded_font(id);
                let face = self.font_system.db().face(loaded.font.id())?;
                (face.style == Style::Normal).then_some(loaded.variable_weight.unwrap_or(face.weight))
            });
        let (regular, semibold, bold) = (regular?, semibold?, bold?);
        (regular == Weight::NORMAL && semibold >= Weight::SEMIBOLD && bold >= semibold).then_some(bold)
    }

    fn get_loaded_font(&self, font_id: FontId) -> Option<&LoadedFont> {
        Some(self.loaded_fonts.get(font_id.0)?.drawable(&self.loaded_fonts))
    }

    fn loaded_font(&self, font_id: FontId) -> &LoadedFont {
        self.get_loaded_font(font_id).expect("invalid font ID")
    }

    #[cfg(target_os = "linux")]
    fn drawable_id(&self, font_id: FontId) -> FontId {
        match self.loaded_fonts[font_id.0] {
            FontEntry::Drawable(_) => font_id,
            FontEntry::Layout { drawable, .. } | FontEntry::Ink { drawable, .. } => drawable,
        }
    }

    fn font_match_properties(&self, font_id: FontId) -> Option<FontMatchProperties> {
        let loaded_font = self.loaded_font(font_id);
        let Some(face) = self.font_system.db().face(loaded_font.font.id()) else {
            log::warn!("font face not found in database for font_id {:?}", font_id);
            return None;
        };
        let Some(first_family) = face.families.first() else {
            log::warn!("font face has no family names for font_id {:?}", font_id);
            return None;
        };

        let primary_weight = loaded_font.variable_weight.unwrap_or(face.weight);
        let fallback_weight = match self.loaded_fonts[font_id.0] {
            FontEntry::Layout { target, .. } => target,
            _ => primary_weight,
        };
        Some(FontMatchProperties {
            primary_family_name: first_family.0.clone().into(),
            stretch: face.stretch,
            primary_style: face.style,
            fallback_style: if face.style == Style::Normal && self.loaded_fonts[font_id.0].options().slant_if_upright {
                Style::Italic
            } else {
                face.style
            },
            primary_weight,
            fallback_weight,
            features: loaded_font.features.clone(),
            fallback_chain: Arc::clone(&self.loaded_font(loaded_font.base_id).user_fallback_chain),
        })
    }

    fn prewarm_fonts(&mut self, font_ids: &[FontId]) {
        for &font_id in font_ids {
            let Some(properties) = self.font_match_properties(font_id) else {
                continue;
            };
            let primary_attributes = properties.primary_attributes(font_id);
            self.font_system.get_font_matches(&primary_attributes);
            if properties.split_automatic() {
                let automatic = properties.fallback_attributes(font_id, &properties.primary_family_name);
                self.font_system.get_font_matches(&automatic);
            }

            for family in &*properties.fallback_chain {
                let face = if cfg!(target_os = "linux") {
                    family.faces.iter().min_by_key(|face| face.rank(&properties))
                } else {
                    family.faces.first()
                };
                if let Some(face) = face {
                    self.font_system.get_font_matches(&listed_attributes(&properties, face));
                }
            }
        }
    }

    fn listed_face(&mut self, id: FontId) -> Option<ListedFace> {
        let font = &self.loaded_font(id).font;
        let original = font.id();
        let mut face = self.font_system.db().face(original)?.clone();
        let weight_axis = font.as_swash().variations().find_by_tag(swash::tag_from_bytes(b"wght"))
            .map(|axis| (axis.min_value(), axis.max_value()));
        let (stretch, style, nominal_weight) = (face.stretch, face.style, face.weight);
        let selector = if !cfg!(target_os = "linux") {
            face.families.first()?.0.clone().into()
        } else if let Some(selector) = self.listed_selectors.get(&original) {
            selector.clone()
        } else {
            // Cosmic matches families, not face IDs. Give this face its own
            // selector so another member cannot take over at the same weight.
            let name = format!("\0rex-listed-{original}");
            let language = face.families.first()?.1;
            face.families = vec![(name.clone(), language)];
            let alias = self.font_system.db_mut().push_face_info(face);
            self.listed_originals.insert(alias, original);
            let selector = SharedString::from(name);
            self.listed_selectors.insert(original, selector.clone());
            selector
        };
        Some(ListedFace { id, selector, stretch, style, nominal_weight, weight_axis })
    }

    fn pick_listed_face(&self, properties: &FontMatchProperties, cluster: &str) -> Option<(usize, usize)> {
        if properties.fallback_chain.is_empty() {
            return None;
        }
        let mut chars = cluster.chars();
        let first = chars.next().expect("nonempty grapheme");
        let parsed = chars.next().map(|_| parse_cluster(cluster));
        let covers = |face: &ListedFace| {
            let loaded = self.loaded_font(face.id);
            #[cfg(target_os = "linux")]
            if loaded.emoji_family {
                return false;
            }
            let map = loaded.font.as_swash().charmap();
            match &parsed {
                None => map.map(first) != 0,
                Some(parts) => parts.iter().all(|part| {
                    let mut part = *part;
                    part.map(|ch| map.map(ch)) == Status::Complete
                }),
            }
        };
        properties.fallback_chain.iter().enumerate().find_map(|(family_index, family)| {
            family.faces.iter().enumerate()
                .filter(|(_, face)| covers(face))
                .min_by_key(|(_, face)| face.rank(properties))
                .map(|(face_index, _)| (family_index, face_index))
        })
    }

    #[profiling::function]
    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.font_ids_by_family_cache.clear();
        #[cfg(target_os = "linux")]
        self.variants.clear_matches();
        let db = self.font_system.db_mut();
        for bytes in fonts {
            db.load_font_source(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        }
        if self.system_ui_fallback.is_some() && self.has_preferred_ui_family() {
            self.system_ui_fallback = None;
        }
        Ok(())
    }

    #[profiling::function]
    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
        fallbacks: Option<&FontFallbacks>,
        for_fallback: bool,
    ) -> Result<SmallVec<[FontId; 4]>> {
        let loaded_font_key = FontKey::new(
            SharedString::from(name.to_owned()),
            features.clone(),
            fallbacks.cloned(),
        );

        // recurse with `fallbacks = None` so a fallback family cannot pull in
        // another chain. missing fallback families are dropped so a typo in
        // settings still lets the primary family load.
        let user_fallback_chain: Arc<[ListedFallback]> = match fallbacks {
            Some(fallbacks) if !fallbacks.fallback_list().is_empty() => {
                let mut chain = Vec::new();
                for fallback_name in fallbacks.fallback_list() {
                    let ids = self.load_family(fallback_name, features, None, cfg!(target_os = "linux"))?;
                    let faces: SmallVec<_> = ids.into_iter().filter_map(|id| self.listed_face(id)).collect();
                    if !faces.is_empty() {
                        chain.push(ListedFallback { faces });
                    }
                }
                Arc::from(chain)
            }
            _ => Arc::from(Vec::new()),
        };

        let ui_family = self.system_ui_fallback.as_deref().unwrap_or(&self.preferred_ui_family);
        let name = gpui::font_name_with_fallbacks(name, ui_family);

        let families = self
            .font_system
            .db()
            .faces()
            .filter(|face| !self.listed_originals.contains_key(&face.id)
                && face.families.iter().any(|family| *name == family.0))
            .map(|face| (face.id, face.post_script_name.clone()))
            .collect::<SmallVec<[_; 4]>>();

        let cosmic_features = cosmic_font_features(features)?;

        let mut loaded_font_ids = SmallVec::new();
        for (database_id, postscript_name) in families {
            let key = LoadedFontKey {
                database_id,
                font: loaded_font_key.clone(),
            };
            if let Some(&font_id) = self.loaded_font_ids_by_key.get(&key)
                && (for_fallback || primary_can_measure(&self.loaded_font(font_id).font, &postscript_name))
            {
                let FontEntry::Drawable(font) = &mut self.loaded_fonts[font_id.0] else {
                    unreachable!("family entries are canonical faces");
                };
                font.user_fallback_chain = Arc::clone(&user_fallback_chain);
                loaded_font_ids.push(font_id);
                continue;
            }

            let font = self
                .font_system
                .get_font(database_id, cosmic_text::Weight::NORMAL)
                .context("Could not load font")?;

            if !for_fallback && !primary_can_measure(&font, &postscript_name) {
                continue;
            };

            let font_id = FontId(self.loaded_fonts.len());
            loaded_font_ids.push(font_id);
            self.loaded_fonts.push(FontEntry::Drawable(LoadedFont {
                base_id: font_id,
                #[cfg(target_os = "linux")]
                has_color_tables: emoji_fallback::has_color_tables(font.as_swash()),
                #[cfg(target_os = "linux")]
                emoji_family: name == emoji_fallback::EMOJI_FAMILY,
                font,
                features: cosmic_features.clone(),
                #[cfg(not(target_os = "linux"))]
                has_color_glyphs: has_color_glyphs(self.font_system.db(), database_id),
                user_fallback_chain: Arc::clone(&user_fallback_chain),
                variable_weight: None,
                coords: SmallVec::new(),
            }));
            self.loaded_font_ids_by_key.insert(key, font_id);
        }

        Ok(loaded_font_ids)
    }

    fn instance_for_weight(&mut self, base: FontId, requested: Weight) -> FontId {
        if !cfg!(target_os = "linux") {
            return base;
        }
        let base = self.loaded_font(base).base_id;
        let font = self.loaded_font(base);
        let variations = font.font.as_swash().variations();
        let Some(axis) = variations.find_by_tag(swash::tag_from_bytes(b"wght")) else {
            return base;
        };
        let weight = clamp_weight(requested, axis.min_value(), axis.max_value());
        // The uninstanced face can be shared if both shaping and rasterization use its default.
        if axis.normalize(f32::from(weight.0)) == 0
            && self
                .font_system
                .db()
                .face(font.font.id())
                .is_some_and(|face| face.weight == weight)
        {
            return base;
        }
        // Distinct IDs keep layout, raster bounds and atlas entries from aliasing.
        let key = (base, weight);
        if let Some(&id) = self.weight_instances.get(&key) {
            return id;
        }
        let mut font = font.clone();
        font.coords = variations
            .normalized_coords([("wght", f32::from(weight.0))])
            .collect();
        font.variable_weight = Some(weight);
        let id = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(FontEntry::Drawable(font));
        self.weight_instances.insert(key, id);
        id
    }

    fn layout_font_id(&mut self, base: FontId, requested: gpui::FontWeight) -> FontId {
        let target = Weight(requested.0.round() as u16);
        let drawable = self.instance_for_weight(base, target);
        if !cfg!(target_os = "linux") || !(100.0..=900.0).contains(&requested.0) {
            return drawable;
        }
        let font = self.loaded_font(drawable);
        let weight = font.variable_weight.or_else(|| self.font_system.db().face(font.font.id()).map(|face| face.weight));
        if weight == Some(target) {
            return drawable;
        }
        self.layout_alias(drawable, target, GlyphOptions::default())
    }

    // The layout key must retain requests that only a fallback face can satisfy.
    fn layout_alias(&mut self, drawable: FontId, target: Weight, options: GlyphOptions) -> FontId {
        let key = (drawable, target, options);
        if let Some(&alias) = self.layout_aliases.get(&key) {
            return alias;
        }
        let alias = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(FontEntry::Layout { drawable, target, options });
        self.layout_aliases.insert(key, alias);
        alias
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let font = self.loaded_font(font_id);
        let glyph_metrics = font.font.as_swash().glyph_metrics(&font.coords);
        Ok(Size {
            width: glyph_metrics.advance_width(glyph_id.0 as u16),
            height: glyph_metrics.advance_height(glyph_id.0 as u16),
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let glyph_id = self.loaded_font(font_id).font.as_swash().charmap().map(ch);
        if glyph_id == 0 {
            None
        } else {
            Some(GlyphId(glyph_id.into()))
        }
    }

    fn raster_bounds(&mut self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let raster = self.render_glyph_raster(params)?;
        let bounds = raster.bounds;
        if !bounds.is_zero() {
            self.pending_glyph_images.insert(params.clone(), raster);
        }
        Ok(bounds)
    }

    #[profiling::function]
    fn rasterize_glyph(
        &mut self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        }

        let mut image = match self.pending_glyph_images.remove(params) {
            Some(raster) => raster,
            None => self.render_glyph_raster(params)?,
        }
        .image;
        let bitmap_size = size(image.placement.width.into(), image.placement.height.into());
        match image.content {
            swash::scale::image::Content::Color | swash::scale::image::Content::SubpixelMask => {
                // Convert from RGBA to BGRA.
                for pixel in image.data.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                Ok((bitmap_size, image.data))
            }
            swash::scale::image::Content::Mask => {
                if params.subpixel_rendering {
                    // We must always return RGBA data when subpixel rendering is requested.
                    let expanded = image.data.iter().flat_map(|&a| [a, a, a, a]).collect();
                    Ok((bitmap_size, expanded))
                } else {
                    Ok((bitmap_size, image.data))
                }
            }
        }
    }

    fn render_glyph_raster(&mut self, params: &RenderGlyphParams) -> Result<GlyphRaster> {
        #[cfg(target_os = "linux")]
        if params.is_emoji {
            return self.render_color_glyph(params);
        }
        #[cfg(target_os = "linux")]
        if let FontEntry::Ink { ink, .. } = self.loaded_fonts[params.font_id.0] {
            let mut source = params.clone();
            source.subpixel_rendering &= !ink.aliased;
            let mut image = self.render_outline_or_swash(&source, false)?;
            ink.apply(&mut image, f32::from(params.font_size) * params.scale_factor);
            return Ok(image.into());
        }
        self.render_outline_or_swash(params, false).map(Into::into)
    }

    #[cfg(target_os = "linux")]
    fn render_color_glyph(&self, params: &RenderGlyphParams) -> Result<GlyphRaster> {
        let loaded = self.loaded_font(params.font_id);
        let index = self.font_system.db().face(loaded.font.id()).context("glyph face not found")?.index;
        let font = skrifa::raw::FontRef::from_index(loaded.font.data(), index)?;
        let glyph_id = params.glyph_id.0.try_into()?;
        let pixel_size = f32::from(params.font_size);
        let scale = params.scale_factor;
        let render = |ppem| {
            colr_glyph::render(&font, &loaded.coords, glyph_id, ppem)
                .or_else(|| bitmap_glyph::render(&font, glyph_id, ppem))
        };
        if let Some(image) = render(pixel_size * scale) {
            return Ok(image.into());
        }
        // Layout checked ink at the logical size. Cap the texture, not the sprite.
        let fallback = || {
            let image = (scale != 1.).then(|| render(pixel_size)).flatten()?;
            let placement = glyph_tile::scale_placement(image.placement, scale)?;
            Some(GlyphRaster::new(glyph_tile::resample_color(image, scale)?, placement))
        };
        fallback().context("no drawable color glyph within raster limits")
    }

    fn render_outline_or_swash(&mut self, params: &RenderGlyphParams, ink_probe: bool) -> Result<Image> {
        let loaded_font = self.loaded_fonts[params.font_id.0].drawable(&self.loaded_fonts);
        let font_ref = loaded_font.font.as_swash();
        let ppem = f32::from(params.font_size) * params.scale_factor;
        let glyph_id = params.glyph_id.0.try_into()?;
        #[cfg(target_os = "linux")]
        let outline_only = ink_probe || loaded_font.has_color_tables;
        #[cfg(not(target_os = "linux"))]
        let outline_only = ink_probe;

        #[cfg(target_os = "linux")]
        if outline_only {
            let index = self.font_system.db().face(loaded_font.font.id()).context("glyph face not found")?.index;
            let font = skrifa::raw::FontRef::from_index(loaded_font.font.data(), index)?;
            // The bounded outline path requires TrueType outlines. Keep
            // monochrome CFF on Swash without bitmap or color sources.
            if !colr_glyph::has_postscript_outlines(&font) {
                let offset = (
                    params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32,
                    params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32,
                );
                return Ok(colr_glyph::render_outline(&font, &loaded_font.coords, glyph_id, ppem, offset).unwrap_or_default());
            }
        }

        let subpixel_offset = Vector::new(
            params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
            params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
        );

        let mut scaler = self
            .swash_scale_context
            .builder(font_ref)
            // Empty coordinates also clear the scaler when switching back to a static face.
            .normalized_coords(&loaded_font.coords)
            .size(ppem)
            .hint(true)
            .build();

        let sources: &[Source] = if outline_only {
            &[Source::Outline]
        } else if !cfg!(target_os = "linux") && params.is_emoji {
            &[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]
        } else if loaded_font.variable_weight.is_some() {
            // Embedded strikes cannot follow a variation axis.
            &[Source::Outline, Source::Bitmap(StrikeWith::ExactSize)]
        } else {
            &[Source::Bitmap(StrikeWith::ExactSize), Source::Outline]
        };

        let mut renderer = Render::new(sources);
        if params.subpixel_rendering {
            // There seems to be a bug in Swash where the B and R values are swapped.
            renderer
                .format(Format::subpixel_bgra())
                .offset(subpixel_offset);
        } else {
            renderer.format(Format::Alpha).offset(subpixel_offset);
        }

        // A glyph without an image, such as an empty color glyph, has empty bounds.
        Ok(renderer.render(&mut scaler, glyph_id).unwrap_or_default())
    }

    fn drawable_font_id(
        &mut self,
        metadata: FontId,
        database_id: cosmic_text::fontdb::ID,
        weight: Weight,
    ) -> Result<FontId> {
        let database_id = self.original_face(database_id);
        let font = self.loaded_font(metadata);
        let base = if database_id == DatabaseId::dummy() || font.font.id() == database_id {
            font.base_id
        } else {
            self.fallback_base(database_id)?
        };
        Ok(self.instance_for_weight(base, weight))
    }

    fn original_face(&self, id: DatabaseId) -> DatabaseId {
        self.listed_originals.get(&id).copied().unwrap_or(id)
    }

    // Shaping already applied the run's features. Intern output-only faces by
    // database ID, which distinguishes faces in a collection.
    fn fallback_base(&mut self, id: cosmic_text::fontdb::ID) -> Result<FontId> {
        if let Some(&base) = self.fallback_bases.get(&id) {
            return Ok(base);
        }
        let font = self
            .font_system
            .get_font(id, Weight::NORMAL)
            .context("failed to get fallback font from cosmic-text font system")?;
        let base = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(FontEntry::Drawable(LoadedFont {
            base_id: base,
            #[cfg(target_os = "linux")]
            has_color_tables: emoji_fallback::has_color_tables(font.as_swash()),
            #[cfg(target_os = "linux")]
            emoji_family: false,
            font,
            features: CosmicFontFeatures::new(),
            #[cfg(not(target_os = "linux"))]
            has_color_glyphs: has_color_glyphs(self.font_system.db(), id),
            user_fallback_chain: Arc::from(Vec::new()),
            variable_weight: None,
            coords: SmallVec::new(),
        }));
        self.fallback_bases.insert(id, base);
        Ok(base)
    }

    fn private_glyph_font(&mut self, ch: char) -> Option<FontId> {
        if let Some((id, eligible)) = self.missing_glyph_font {
            return eligible(ch).then_some(id);
        }
        let (bytes, eligible) = self.pending_missing_glyph_font.filter(|(_, eligible)| eligible(ch))?;
        self.pending_missing_glyph_font = None;
        // A separate database keeps this face out of lookup, automatic fallback and font pickers.
        let mut db = cosmic_text::fontdb::Database::new();
        let faces = db.load_font_source(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        let font = Arc::new(CosmicTextFont::new(&db, *faces.first()?, Weight::NORMAL)?);
        let id = FontId(self.loaded_fonts.len());
        self.loaded_fonts.push(FontEntry::Drawable(LoadedFont {
            base_id: id,
            font,
            features: CosmicFontFeatures::new(),
            #[cfg(target_os = "linux")]
            has_color_tables: false,
            #[cfg(target_os = "linux")]
            emoji_family: false,
            #[cfg(not(target_os = "linux"))]
            has_color_glyphs: false,
            user_fallback_chain: Arc::from([]),
            variable_weight: None,
            coords: SmallVec::new(),
        }));
        self.missing_glyph_font = Some((id, eligible));
        Some(id)
    }

    fn fill_missing_glyphs(&mut self, line: &mut ShapeLine, text: &str) {
        if text.is_ascii() || (self.pending_missing_glyph_font.is_none() && self.missing_glyph_font.is_none()) {
            return;
        }
        for glyph in line.spans.iter_mut().flat_map(|span| &mut span.words).flat_map(|word| &mut word.glyphs) {
            if glyph.glyph_id != 0 {
                continue;
            }
            let Some(cluster) = text.get(glyph.start..glyph.end) else { continue };
            let mut chars = cluster.chars();
            let (Some(ch), None) = (chars.next(), chars.next()) else { continue };
            let Some(id) = self.private_glyph_font(ch) else { continue };
            let Some(glyph_id) = self.glyph_for_char(id, ch) else { continue };
            let std::result::Result::Ok(advance) = self.advance(id, glyph_id) else { continue };
            // Keep the existing line metrics; only the missing glyph and its horizontal advance change.
            glyph.glyph_id = glyph_id.0 as u16;
            glyph.font_id = DatabaseId::dummy();
            glyph.metadata = id.0;
            glyph.font_weight = Weight::NORMAL;
            glyph.x_advance = advance.width / f32::from(self.loaded_font(id).font.metrics().units_per_em);
            glyph.x_offset = 0.;
            glyph.y_offset = 0.;
        }
    }

    fn retry_fallback_clusters(
        &self,
        text: &str,
        line: &ShapeLine,
        retries: &[FallbackWeightRetry],
        attrs: &mut AttrsList,
    ) -> bool {
        if retries.is_empty() {
            return false;
        }
        let mut changed = false;
        for glyph in line.spans.iter().flat_map(|span| &span.words).flat_map(|word| &word.glyphs) {
            let index = retries.partition_point(|retry| retry.range.end <= glyph.start);
            let Some(retry) = retries.get(index).filter(|retry| retry.range.contains(&glyph.start)) else {
                continue;
            };
            if self.original_face(glyph.font_id) == retry.face && glyph.glyph_id != 0 {
                continue;
            }
            // The primary may map the base but fail to shape the cluster.
            // Keep any listed face that can draw it ahead of system fallback.
            let range = cluster_range(text, &retry.range, glyph.start, glyph.end);
            let cluster = &text[range.clone()];
            if retry.try_listed && !cluster.is_ascii()
                && let Some(properties) = self.font_match_properties(retry.primary)
                && let Some((family, face)) = self.pick_listed_face(&properties, cluster)
            {
                attrs.add_span(range, &listed_attributes(&properties, &properties.fallback_chain[family].faces[face]));
                changed = true;
            } else if let Some(automatic) = &retry.automatic {
                attrs.add_span(range, &automatic.as_attrs());
                changed = true;
            }
        }
        changed
    }

    #[profiling::function]
    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        if contains_paragraph_separator(text) {
            self.layout_line_with_separators(text, font_size, font_runs)
        } else {
            self.layout_line_no_separators(text, font_size, font_runs)
        }
    }

    fn layout_line_with_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        let mut layout = LineLayout {
            font_size,
            len: text.len(),
            ..Default::default()
        };
        let mut paragraph_start = 0;

        for (separator_start, separator) in text
            .char_indices()
            .filter(|(_, character)| is_paragraph_separator(*character))
        {
            let separator_end = separator_start + separator.len_utf8();
            self.shape_segment(
                text,
                paragraph_start..separator_start,
                font_size,
                font_runs,
                &mut layout,
            );
            self.shape_segment(
                text,
                separator_start..separator_end,
                font_size,
                font_runs,
                &mut layout,
            );
            paragraph_start = separator_end;
        }

        self.shape_segment(
            text,
            paragraph_start..text.len(),
            font_size,
            font_runs,
            &mut layout,
        );

        layout
    }

    fn shape_segment(
        &mut self,
        text: &str,
        range: Range<usize>,
        font_size: Pixels,
        font_runs: &[FontRun],
        layout: &mut LineLayout,
    ) {
        if range.is_empty() {
            return;
        }

        let segment_font_runs = clip_font_runs(font_runs, range.clone());
        let segment =
            self.layout_line_no_separators(&text[range.clone()], font_size, &segment_font_runs);

        for mut run in segment.runs {
            run.glyphs.translate(range.start, layout.width);
            if let Some(same_run) = layout
                .runs
                .last_mut()
                .filter(|last| last.font_id == run.font_id)
            {
                same_run.glyphs.append(&mut run.glyphs);
            } else {
                layout.runs.push(run);
            }
        }

        layout.width += segment.width;
        layout.ascent = layout.ascent.max(segment.ascent);
        layout.descent = layout.descent.max(segment.descent);
    }

    fn layout_line_no_separators(
        &mut self,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> LineLayout {
        let mut attrs_list = AttrsList::new(&Attrs::new());
        let mut weight_retries = SmallVec::<[FallbackWeightRetry; 4]>::new();
        #[cfg(target_os = "linux")]
        let mut options = SmallVec::<[(Range<usize>, GlyphOptions); 2]>::new();
        let mut offs = 0;
        for run in font_runs {
            let run_end = offs + run.len;

            let Some(properties) = self.font_match_properties(run.font_id) else {
                offs = run_end;
                continue;
            };

            let primary_attrs = properties.primary_attributes(run.font_id);
            let automatic_attrs = properties.fallback_attributes(run.font_id, &properties.primary_family_name);
            #[cfg(target_os = "linux")]
            {
                let requested = self.loaded_fonts[run.font_id.0].options();
                if requested != GlyphOptions::default() {
                    options.push((offs..run_end, requested));
                }
            }
            let split_automatic = properties.split_automatic();
            let has_list = !properties.fallback_chain.is_empty();
            let spans = compute_run_spans(text, offs, run.len, split_automatic || has_list, |current, cluster| {
                let covers = |id, ch| self.glyph_for_char(id, ch).is_some();
                choose_run_slot(cluster, split_automatic, |ch| covers(run.font_id, ch), |ch| {
                    if cfg!(target_os = "linux") {
                        self.pick_listed_face(&properties, cluster)
                    } else {
                        pick_legacy_listed_face(ch, current, &properties.fallback_chain, &covers)
                    }
                })
            });

            for span in spans {
                let listed_attrs;
                let attrs = match span.slot {
                    RunSlot::Primary => &primary_attrs,
                    RunSlot::Listed(family, face) => {
                        listed_attrs = listed_attributes(&properties, &properties.fallback_chain[family].faces[face]);
                        &listed_attrs
                    }
                    RunSlot::Automatic => &automatic_attrs,
                };
                let range = span.start..span.end;
                let try_listed = cfg!(target_os = "linux") && has_list && span.slot == RunSlot::Primary;
                let retry_automatic = attrs.weight != properties.fallback_weight
                    || (properties.primary_style != properties.fallback_style && attrs.style != properties.fallback_style);
                if try_listed || retry_automatic {
                    weight_retries.push(FallbackWeightRetry {
                        range: range.clone(),
                        face: self.loaded_font(FontId(attrs.metadata)).font.id(),
                        primary: run.font_id,
                        try_listed,
                        automatic: retry_automatic.then(|| AttrsOwned::new(&automatic_attrs)),
                    });
                }
                attrs_list.add_span(range, attrs);
            }
            offs = run_end;
        }

        let mut line = ShapeLine::new(
            &mut self.font_system,
            text,
            &attrs_list,
            cosmic_text::Shaping::Advanced,
            4,
        );
        if self.retry_fallback_clusters(text, &line, &weight_retries, &mut attrs_list) {
            line.build(
                &mut self.font_system,
                text,
                &attrs_list,
                cosmic_text::Shaping::Advanced,
                4,
            );
        }
        #[cfg(target_os = "linux")]
        let emoji = self.select_emoji(&mut line, text, font_runs, font_size);
        self.fill_missing_glyphs(&mut line, text);
        let mut layout_lines = Vec::with_capacity(1);
        line.layout_to_buffer(
            &mut self.scratch,
            f32::from(font_size),
            None, // We do our own wrapping
            cosmic_text::Wrap::None,
            Ellipsize::None,
            None,
            &mut layout_lines,
            None,
            cosmic_text::Hinting::Disabled,
        );

        let Some(layout) = layout_lines.first() else {
            return LineLayout {
                font_size,
                width: Pixels::ZERO,
                ascent: Pixels::ZERO,
                descent: Pixels::ZERO,
                runs: Vec::new(),
                len: text.len(),
            };
        };

        let missing_glyphs = self.missing_glyph_sink.as_ref().map(|_| {
            self.missing_glyphs(
                text,
                font_runs,
                layout
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.glyph_id == 0)
                    .map(|glyph| glyph.start),
            )
        });

        let mut runs: Vec<ShapedRun> = Vec::new();
        let mut last_drawable = None;
        for glyph in &layout.glyphs {
            let key = (FontId(glyph.metadata), glyph.font_id, glyph.font_weight);
            let font_id = match last_drawable {
                Some((last_key, id)) if last_key == key => id,
                _ => match self.drawable_font_id(key.0, key.1, key.2) {
                    std::result::Result::Ok(id) => {
                        last_drawable = Some((key, id));
                        id
                    }
                    Err(error) => {
                        log::warn!("failed to resolve cosmic font id {:?}: {error:#}", glyph.font_id);
                        continue;
                    }
                },
            };
            #[cfg(not(target_os = "linux"))]
            let (glyph_id, is_emoji) = (glyph.glyph_id, self.loaded_font(font_id).has_color_glyphs);
            #[cfg(target_os = "linux")]
            let (glyph_id, is_emoji) = (glyph.glyph_id, glyph.glyph_id != 0
                && self.loaded_font(font_id).has_color_tables && emoji.contains(glyph.start)
                && self.drawable_color(font_id, glyph.glyph_id, font_size));

            // Listed faces and emoji replacements can overwrite Cosmic's metadata.
            #[cfg(target_os = "linux")]
            let font_id = if is_emoji || options.is_empty() {
                font_id
            } else {
                let index = options.partition_point(|(range, _)| range.end <= glyph.start);
                match options.get(index) {
                    Some((range, requested)) if range.contains(&glyph.start) => self.ink_id(font_id, *requested),
                    _ => font_id,
                }
            };

            let shaped_glyph = ShapedGlyph {
                id: GlyphId(u32::from(glyph_id)),
                position: point(
                    (glyph.x + glyph.x_offset * f32::from(font_size)).into(),
                    (glyph.y - glyph.y_offset * f32::from(font_size)).into(),
                ),
                index: glyph.start,
                is_emoji,
            };

            if let Some(last_run) = runs
                .last_mut()
                .filter(|last_run| last_run.font_id == font_id)
            {
                last_run.glyphs.push(shaped_glyph);
            } else {
                runs.push(ShapedRun {
                    font_id,
                    glyphs: gpui::ShapedGlyphs::from_vec(vec![shaped_glyph]),
                });
            }
        }

        if let Some((sink, missing_glyphs)) = self.missing_glyph_sink.as_ref().zip(missing_glyphs) {
            sink.report(missing_glyphs);
        }

        LineLayout {
            font_size,
            width: layout.w.into(),
            ascent: layout.max_ascent.into(),
            descent: layout.max_descent.into(),
            runs,
            len: text.len(),
        }
    }

    fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        let mut missing_text_indices = missing_text_indices.into_iter().peekable();
        if missing_text_indices.peek().is_none() {
            return Vec::new();
        }
        let mut missing_text_indices = missing_text_indices.collect::<Vec<_>>();
        missing_text_indices.sort_unstable();
        missing_text_indices.dedup();

        let mut font_run_index = 0;
        let mut font_run_end = font_runs.first().map_or(0, |font_run| font_run.len);
        let mut missing_glyphs = Vec::new();
        let mut missing_index = 0;
        for (grapheme_start, grapheme) in text.grapheme_indices(true) {
            let grapheme_end = grapheme_start + grapheme.len();
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_start)
            {
                missing_index += 1;
            }
            let Some(&text_index) = missing_text_indices.get(missing_index) else {
                break;
            };
            if text_index >= grapheme_end {
                continue;
            }

            while font_run_end <= text_index && font_run_index + 1 < font_runs.len() {
                font_run_index += 1;
                let Some(font_run) = font_runs.get(font_run_index) else {
                    break;
                };
                font_run_end += font_run.len;
            }
            let font_class = self.fallback_font_class(
                font_runs
                    .get(font_run_index)
                    .or_else(|| font_runs.last())
                    .map(|font_run| font_run.font_id),
            );
            missing_glyphs.push(MissingGlyph::new(grapheme.into(), font_class));
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_end)
            {
                missing_index += 1;
            }
        }
        missing_glyphs
    }

    fn fallback_font_class(&self, font_id: Option<FontId>) -> FallbackFontClass {
        let Some(font_id) = font_id else {
            return FallbackFontClass::Proportional;
        };
        let loaded_font = self.loaded_font(font_id);
        let is_monospace = self
            .font_system
            .db()
            .face(loaded_font.font.id())
            .is_some_and(|face| face.monospaced);
        if is_monospace {
            FallbackFontClass::Monospace
        } else {
            FallbackFontClass::Proportional
        }
    }
}

#[inline(always)]
fn is_paragraph_separator(character: char) -> bool {
    unicode_bidi::bidi_class(character) == unicode_bidi::BidiClass::B
}

fn contains_paragraph_separator(text: &str) -> bool {
    if text
        .bytes()
        .any(|byte| matches!(byte, b'\n' | b'\r' | 0x1c | 0x1d | 0x1e))
    {
        return true;
    }

    !text.is_ascii() && text.chars().any(is_paragraph_separator)
}

fn clip_font_runs(font_runs: &[FontRun], range: Range<usize>) -> SmallVec<[FontRun; 4]> {
    let mut clipped = SmallVec::new();
    let mut offs = 0;
    for run in font_runs {
        let run_start = offs;
        offs += run.len;
        if offs <= range.start {
            continue;
        }
        if run_start >= range.end {
            break;
        }
        let start = run_start.max(range.start);
        let end = offs.min(range.end);
        if start < end {
            clipped.push(FontRun {
                len: end - start,
                font_id: run.font_id,
            });
        }
    }
    clipped
}

#[cfg(feature = "font-kit")]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    let candidate_properties = candidates
        .iter()
        .map(|font_id| {
            let database_id = state.loaded_font(*font_id).font.id();
            let face_info = state
                .font_system
                .db()
                .face(database_id)
                .context("font face not found in database")?;
            Ok(face_info_into_properties(face_info))
        })
        .collect::<Result<SmallVec<[_; 4]>>>()?;

    let ix =
        font_kit::matching::find_best_match(&candidate_properties, &font_into_properties(font))
            .context("requested font family contains no font matching the other parameters")?;

    Ok(ix)
}

#[cfg(not(feature = "font-kit"))]
fn find_best_match(
    font: &Font,
    candidates: &[FontId],
    state: &CosmicTextSystemState,
) -> Result<usize> {
    if candidates.is_empty() {
        anyhow::bail!("requested font family contains no font matching the other parameters");
    }
    if candidates.len() == 1 {
        return Ok(0);
    }

    let target_weight = font.weight.0;
    let target_italic = matches!(
        font.style,
        gpui::FontStyle::Italic | gpui::FontStyle::Oblique
    );

    let mut best_index = 0;
    let mut best_score = u32::MAX;

    for (index, font_id) in candidates.iter().enumerate() {
        let database_id = state.loaded_font(*font_id).font.id();
        let face_info = state
            .font_system
            .db()
            .face(database_id)
            .context("font face not found in database")?;

        let is_italic = matches!(
            face_info.style,
            cosmic_text::Style::Italic | cosmic_text::Style::Oblique
        );
        let style_penalty: u32 = if is_italic == target_italic { 0 } else { 1000 };
        let weight_diff = (face_info.weight.0 as i32 - target_weight as i32).unsigned_abs();
        let score = style_penalty + weight_diff;

        if score < best_score {
            best_score = score;
            best_index = index;
        }
    }

    Ok(best_index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunSlot {
    Primary,
    Listed(usize, usize),
    Automatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RunSpan {
    start: usize,
    end: usize,
    slot: RunSlot,
}

struct FallbackWeightRetry {
    range: Range<usize>,
    face: DatabaseId,
    primary: FontId,
    try_listed: bool,
    automatic: Option<AttrsOwned>,
}

fn cluster_range(text: &str, span: &Range<usize>, start: usize, end: usize) -> Range<usize> {
    let offset = span.start;
    let text = &text[span.clone()];
    let mut cluster_start = GraphemeCursor::new(start - offset, text.len(), true);
    let mut cluster_end = GraphemeCursor::new(end.min(span.end) - offset, text.len(), true);
    if !cluster_start.is_boundary(text, 0).expect("complete span") {
        cluster_start.prev_boundary(text, 0).expect("complete span");
    }
    if !cluster_end.is_boundary(text, 0).expect("complete span") {
        cluster_end.next_boundary(text, 0).expect("complete span");
    }
    offset + cluster_start.cur_cursor()..offset + cluster_end.cur_cursor()
}

fn compute_run_spans(
    text: &str,
    run_offset: usize,
    run_len: usize,
    split: bool,
    mut choose_slot: impl FnMut(RunSlot, &str) -> RunSlot,
) -> SmallVec<[RunSpan; 4]> {
    let mut spans = SmallVec::new();
    let run_end = run_offset + run_len;
    if run_end <= run_offset {
        return spans;
    }
    let mut span = RunSpan { start: run_offset, end: run_end, slot: RunSlot::Primary };
    if split {
        for (offset, grapheme) in text[run_offset..run_end].grapheme_indices(true) {
            let slot = choose_slot(span.slot, grapheme);
            if span.slot != slot {
                let start = run_offset + offset;
                if span.start < start {
                    spans.push(RunSpan { end: start, ..span });
                }
                span.start = start;
                span.slot = slot;
            }
        }
    }
    spans.push(span);
    spans
}

fn parse_cluster(cluster: &str) -> SmallVec<[CharCluster; 1]> {
    let script = cluster.chars().map(|ch| ch.script())
        .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
        .unwrap_or(Script::Common);
    let tokens = cluster.char_indices().map(|(offset, ch)| Token {
        ch, offset: offset as u32, len: ch.len_utf8() as u8, info: ch.into(), data: 0,
    });
    // The cluster mapper also considers composed forms and ignorable
    // characters that do not need their own glyphs.
    let mut parser = Parser::new(script, tokens);
    let mut parts = SmallVec::new();
    let mut part = CharCluster::new();
    while parser.next(&mut part) {
        parts.push(part);
    }
    parts
}

fn choose_run_slot(
    cluster: &str,
    split_automatic: bool,
    primary_covers: impl FnOnce(char) -> bool,
    pick_listed: impl FnOnce(char) -> Option<(usize, usize)>,
) -> RunSlot {
    let ch = cluster.chars().next().expect("nonempty grapheme");
    if ch.is_control() || primary_covers(ch) {
        return RunSlot::Primary;
    }
    if !cluster.is_ascii() && let Some((family, face)) = pick_listed(ch) {
        return RunSlot::Listed(family, face);
    }
    // An unavailable requested weight can make Cosmic skip the primary.
    if split_automatic { RunSlot::Automatic } else { RunSlot::Primary }
}

fn pick_legacy_listed_face(
    ch: char,
    current: RunSlot,
    chain: &[ListedFallback],
    covers: &impl Fn(FontId, char) -> bool,
) -> Option<(usize, usize)> {
    let covers = |ix: usize| covers(chain[ix].faces[0].id, ch);
    match current {
        RunSlot::Listed(ix, _) if covers(ix) => Some((ix, 0)),
        _ => (0..chain.len()).find(|&ix| covers(ix)).map(|ix| (ix, 0)),
    }
}

fn listed_attributes<'a>(properties: &'a FontMatchProperties, face: &'a ListedFace) -> Attrs<'a> {
    let attrs = properties.fallback_attributes(face.id, &face.selector);
    if cfg!(target_os = "linux") {
        attrs.stretch(face.stretch).style(face.style).weight(face.weight(properties.fallback_weight))
    } else {
        attrs
    }
}

fn clamp_weight(requested: Weight, min: f32, max: f32) -> Weight {
    Weight(f32::from(requested.0).max(min).min(max).round() as u16)
}

fn primary_can_measure(font: &CosmicTextFont, postscript_name: &str) -> bool {
    // Primary metrics need the width of 'm'. Windows caption icons are the
    // exception because they are requested directly by the storybook.
    font.as_swash().charmap().map('m') != 0
        || matches!(postscript_name, "SegoeFluentIcons" | "Segoe Fluent Icons")
}

fn cosmic_font_features(features: &FontFeatures) -> Result<CosmicFontFeatures> {
    let mut result = CosmicFontFeatures::new();
    for feature in features.0.iter() {
        let name_bytes: [u8; 4] = feature
            .0
            .as_bytes()
            .try_into()
            .context("Incorrect feature flag format")?;

        let tag = cosmic_text::FeatureTag::new(&name_bytes);

        result.set(tag, feature.1);
    }
    Ok(result)
}

#[cfg(feature = "font-kit")]
fn font_into_properties(font: &gpui::Font) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match font.style {
            gpui::FontStyle::Normal => font_kit::properties::Style::Normal,
            gpui::FontStyle::Italic => font_kit::properties::Style::Italic,
            gpui::FontStyle::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(font.weight.0),
        stretch: Default::default(),
    }
}

#[cfg(feature = "font-kit")]
fn face_info_into_properties(
    face_info: &cosmic_text::fontdb::FaceInfo,
) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match face_info.style {
            cosmic_text::Style::Normal => font_kit::properties::Style::Normal,
            cosmic_text::Style::Italic => font_kit::properties::Style::Italic,
            cosmic_text::Style::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(face_info.weight.0.into()),
        stretch: match face_info.stretch {
            cosmic_text::Stretch::Condensed => font_kit::properties::Stretch::CONDENSED,
            cosmic_text::Stretch::Expanded => font_kit::properties::Stretch::EXPANDED,
            cosmic_text::Stretch::ExtraCondensed => font_kit::properties::Stretch::EXTRA_CONDENSED,
            cosmic_text::Stretch::ExtraExpanded => font_kit::properties::Stretch::EXTRA_EXPANDED,
            cosmic_text::Stretch::Normal => font_kit::properties::Stretch::NORMAL,
            cosmic_text::Stretch::SemiCondensed => font_kit::properties::Stretch::SEMI_CONDENSED,
            cosmic_text::Stretch::SemiExpanded => font_kit::properties::Stretch::SEMI_EXPANDED,
            cosmic_text::Stretch::UltraCondensed => font_kit::properties::Stretch::ULTRA_CONDENSED,
            cosmic_text::Stretch::UltraExpanded => font_kit::properties::Stretch::ULTRA_EXPANDED,
        },
    }
}

#[cfg(not(target_os = "linux"))]
fn has_color_glyphs(db: &cosmic_text::fontdb::Database, id: cosmic_text::fontdb::ID) -> bool {
    db.with_face_data(id, |data, face_index| {
        ttf_parser::Face::parse(data, face_index)
            .map(|face| {
                let tables = face.tables();
                tables.colr.is_some() || tables.cbdt.is_some() || tables.sbix.is_some()
            })
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

#[cfg(target_os = "linux")]
mod fontconfig {
    use std::{
        io::{self, Read},
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    // The slower query typically takes about 14 ms. Allow slower font setups
    // without letting a stuck helper hold up the first window indefinitely.
    pub(super) const STARTUP_BUDGET: Duration = Duration::from_millis(250);

    pub(super) fn families(budget: Duration) -> [String; 2] {
        let query = |program: &str, args: &[&str]| {
            let mut command = gpui_util::new_std_command(program);
            // Escape the hyphen so Fontconfig reads it as part of the family name.
            command.args(args).arg(r"sans\-serif:lang=en");
            command
        };
        collect(
            [
                query("fc-match", &["--all", "--format", "%{family[0]}\n"]),
                query(
                    "fc-pattern",
                    &["-c", "--format", r"%{[]family{%{family}\n}}"],
                ),
            ],
            budget,
        )
    }

    fn collect(commands: [Command; 2], budget: Duration) -> [String; 2] {
        let deadline = Instant::now() + budget;
        // Reserve the last 25 ms for kill and reap. Neither a blocked exec nor
        // a kernel wait for a dying helper should hold up the window thread.
        let stop = deadline - Duration::from_millis(25);
        let (send, receive) = std::sync::mpsc::channel();
        for (index, command) in commands.into_iter().enumerate() {
            let send = send.clone();
            let _ = thread::Builder::new().name("Fontconfig".into()).spawn(move || {
                let output = run(command, stop).unwrap_or_default();
                let _ = send.send((index, output));
            });
        }
        drop(send);
        let mut results = [String::new(), String::new()];
        while let Ok((index, output)) = receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            results[index] = output;
        }
        results
    }

    struct Helper(Child);

    impl Drop for Helper {
        fn drop(&mut self) {
            // An error such as ECHILD does not establish ownership of a live PID.
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    fn run(mut command: Command, stop: Instant) -> io::Result<String> {
        // A socket lets the reader time out even if another process inherits stdout.
        let (mut reader, writer) = UnixStream::pair()?;
        if Instant::now() >= stop {
            return Ok(String::new());
        }
        let mut helper = Helper(command
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .stderr(Stdio::null())
            .spawn()?);
        drop(command); // Close our copy of the writer so EOF is observable.
        let mut bytes = Vec::new();
        let mut chunk = [0; 8192];
        while let Some(remaining) = stop.checked_duration_since(Instant::now()) {
            reader.set_read_timeout(Some(remaining))?;
            match reader.read(&mut chunk) {
                // A helper can close stdout before exiting. Never wait unboundedly for status.
                Ok(0) => match helper.0.try_wait()? {
                    Some(status) if status.success() => return Ok(String::from_utf8(bytes).unwrap_or_default()),
                    Some(_) => break,
                    None => thread::sleep(Duration::from_millis(1).min(remaining)),
                },
                // Bound memory if a broken helper writes continuously.
                Ok(n) if bytes.len() + n > 8 * 1024 * 1024 => break,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(String::new())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            fs,
            os::unix::fs::DirBuilderExt,
            path::PathBuf,
            sync::atomic::{AtomicUsize, Ordering},
        };

        struct Scratch(PathBuf);

        impl Scratch {
            fn new() -> Self {
                static NEXT: AtomicUsize = AtomicUsize::new(0);
                loop {
                    let index = NEXT.fetch_add(1, Ordering::Relaxed);
                    let path = std::env::temp_dir().join(format!(
                        "gpui-fontconfig-{}-{index}",
                        std::process::id(),
                    ));
                    match fs::DirBuilder::new().mode(0o700).create(&path) {
                        Ok(()) => return Self(path),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(error) => panic!("failed to create helper directory: {error}"),
                    }
                }
            }

            fn command(&self, name: &str, script: &str) -> Command {
                let mut command = Command::new("/bin/sh");
                command
                    .current_dir(&self.0)
                    .arg("-c")
                    .arg(format!("printf '%s\\n' \"$$\" > \"$0.pid\" || exit 1\n{script}"))
                    .arg(name);
                command
            }

            fn assert_reaped(&self, names: [&str; 2]) {
                // Cleanup can outlast the startup budget on a busy machine.
                // A zombie still has a /proc entry. Check before sleep exits on its own.
                let deadline = Instant::now() + Duration::from_millis(500);
                for name in names {
                    let pid = fs::read_to_string(self.0.join(format!("{name}.pid"))).unwrap();
                    let proc = PathBuf::from("/proc").join(pid.trim());
                    while proc.try_exists().unwrap() {
                        assert!(Instant::now() < deadline, "{name} PID {pid} was not reaped");
                        thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        #[test]
        fn fontconfig_drains_large_stdout_and_discards_stderr_from_both_helpers() {
            // Neither helper can finish until its sibling writes more than a
            // socket buffer. Starting both but draining them serially fails.
            let script = r#"
                printf '%1048576s' '' >&2 || exit 1
                printf '%1048576s' '' || exit 1
                : > "$0.ready" || exit 1
                i=0
                while [ ! -f "$1.ready" ]; do
                    [ "$i" -lt 100 ] || exit 1
                    i=$((i + 1))
                    /bin/sleep 0.01
                done
                printf '%s\n' "$0"
            "#;
            let scratch = Scratch::new();
            let mut ranked = scratch.command("ranked", script);
            ranked.arg("expanded");
            let mut expanded = scratch.command("expanded", script);
            expanded.arg("ranked");
            let [ranked, expanded] = collect([ranked, expanded], Duration::from_secs(5));
            scratch.assert_reaped(["ranked", "expanded"]);
            for (output, suffix) in [(ranked, "ranked\n"), (expanded, "expanded\n")] {
                let padding = output.strip_suffix(suffix).expect("missing stdout suffix");
                assert_eq!(padding.len(), 1024 * 1024);
                assert!(padding.bytes().all(|byte| byte == b' '));
            }
        }

        #[test]
        fn fontconfig_timeout_keeps_successful_sibling_in_either_order() {
            for stalled in [0, 1] {
                let scratch = Scratch::new();
                let names = ["ranked", "expanded"];
                let commands = std::array::from_fn(|i| {
                    let script = if i == stalled {
                        // Keep the same PID, but exit on its own if the timeout is broken.
                        "printf 'partial\\n'; exec /bin/sleep 3"
                    } else {
                        "printf 'family\\n'"
                    };
                    scratch.command(names[i], script)
                });
                let start = Instant::now();
                let results = collect(commands, STARTUP_BUDGET);
                let elapsed = start.elapsed();
                scratch.assert_reaped(names);
                assert!(elapsed < Duration::from_secs(2), "took {elapsed:?}");
                assert_eq!(results[stalled], "");
                assert_eq!(results[1 - stalled], "family\n");
            }
        }

        #[test]
        fn fontconfig_reaps_both_helpers_even_if_one_closes_stdout() {
            let scratch = Scratch::new();
            let commands = [
                scratch.command("ranked", "exec /bin/sleep 3"),
                scratch.command("expanded", "exec /bin/sleep 3 >&-"),
            ];
            let start = Instant::now();
            assert_eq!(collect(commands, STARTUP_BUDGET), ["", ""]);
            assert!(start.elapsed() < Duration::from_secs(2));
            scratch.assert_reaped(["ranked", "expanded"]);
        }

        #[test]
        fn fontconfig_discards_stdout_from_a_failed_helper() {
            let scratch = Scratch::new();
            let failed = scratch.command("failed", "printf 'not a result\\n'; exit 1");
            let success = scratch.command("success", "printf 'family\\n'");
            let results = collect([failed, success], Duration::from_secs(5));
            scratch.assert_reaped(["failed", "success"]);
            assert_eq!(results, ["", "family\n"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "test-support")]
    use std::{cell::RefCell, rc::Rc};
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn all_font_names_tracks_available_families() -> Result<()> {
        let text_system = gpui::TextSystem::new(Arc::new(
            CosmicTextSystem::new_without_system_fonts("IBM Plex Sans"),
        ));
        assert!(text_system.all_font_names().is_empty());

        text_system.add_fonts(vec![Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/lilex/Lilex-Regular.ttf"
        ))])?;
        assert_eq!(text_system.all_font_names(), ["Lilex"]);

        text_system.add_fonts(vec![
            Cow::Borrowed(IBM_PLEX),
            Cow::Borrowed(include_bytes!("../../../assets/fonts/lilex/Lilex-Bold.ttf")),
        ])?;
        assert_eq!(text_system.all_font_names(), ["IBM Plex Sans", "Lilex"]);
        Ok(())
    }

    // Linux detects color glyphs per glyph; see `emoji_fallback`.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn color_glyph_support_is_detected_from_tables() -> Result<()> {
        let platform_text_system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
        let text_system = Arc::new(gpui::TextSystem::new(platform_text_system.clone()));
        text_system.add_fonts(vec![
            Cow::Borrowed(LILEX),
            Cow::Borrowed(include_bytes!("../../gpui/test_fonts/GpuiTestColor.ttf")),
        ])?;

        let monochrome_id = platform_text_system.font_id(&gpui::font("Lilex"))?;
        let color_id = platform_text_system.font_id(&gpui::font("GpuiTestColor"))?;
        assert!(
            !platform_text_system
                .0
                .read()
                .loaded_font(monochrome_id)
                .has_color_glyphs
        );
        assert!(
            platform_text_system
                .0
                .read()
                .loaded_font(color_id)
                .has_color_glyphs
        );

        let layout = platform_text_system.layout_line(
            "Am",
            gpui::px(16.0),
            &[gpui::FontRun {
                font_id: color_id,
                len: 2,
            }],
        );
        let glyphs = layout
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .collect::<Vec<_>>();
        // The fixture maps 'm' to glyph 3, not to a variation selector.
        assert_eq!(
            glyphs.iter().map(|glyph| glyph.id.0).collect::<Vec<_>>(),
            [1, 3]
        );
        assert!(glyphs.iter().all(|glyph| glyph.is_emoji));

        let bounds = |glyph_id| {
            platform_text_system.glyph_raster_bounds(&RenderGlyphParams {
                font_id: color_id,
                glyph_id: GlyphId(glyph_id),
                font_size: gpui::px(16.0),
                subpixel_variant: Default::default(),
                scale_factor: 1.0,
                is_emoji: true,
                subpixel_rendering: false,
                dilation: 0,
            })
        };
        assert!(!bounds(1)?.is_zero());
        assert!(bounds(3)?.is_zero());

        Ok(())
    }

    fn fid(i: usize) -> FontId {
        FontId(i)
    }

    fn chain(ids: &[usize]) -> SmallVec<[ListedFallback; 4]> {
        ids.iter()
            .map(|&i| ListedFallback {
                faces: smallvec::smallvec![ListedFace {
                    id: fid(i), selector: format!("fb{i}").into(), stretch: Stretch::Normal,
                    style: Style::Normal, nominal_weight: Weight::NORMAL, weight_axis: None,
                }],
            })
            .collect()
    }

    fn mock_slot(
        cluster: &str,
        current: RunSlot,
        primary: FontId,
        chain: &[ListedFallback],
        covers: &impl Fn(FontId, char) -> bool,
    ) -> RunSlot {
        choose_run_slot(cluster, false, |ch| covers(primary, ch), |ch| {
            pick_legacy_listed_face(ch, current, chain, covers)
        })
    }

    fn span(start: usize, end: usize, slot: RunSlot) -> RunSpan {
        RunSpan { start, end, slot }
    }

    const IBM_PLEX: &[u8] =
        include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
    const LILEX: &[u8] = include_bytes!("../../../assets/fonts/lilex/Lilex-Regular.ttf");

    /// Every code point of `Bidi_Class=B`, each of which starts a new bidi
    /// paragraph and so can split one line into mixed-direction paragraphs.
    const SEPARATORS: &[char] = &[
        '\u{000a}', '\u{000d}', '\u{001c}', '\u{001d}', '\u{001e}', '\u{0085}', '\u{2029}',
    ];

    fn text_system() -> Result<CosmicTextSystem> {
        let text_system = CosmicTextSystem::new_without_system_fonts("IBM Plex Sans");
        text_system.add_fonts(vec![Cow::Borrowed(IBM_PLEX)])?;
        Ok(text_system)
    }

    #[test]
    fn cached_font_resolution_does_not_wait_for_cold_lookups() -> Result<()> {
        for family in [".ZedSans", "Missing Font"] {
            let platform_text_system = Arc::new(text_system()?);
            let text_system = gpui::TextSystem::new(platform_text_system.clone());
            let cached = gpui::font(family);
            let expected = platform_text_system.font_id(&gpui::font(".ZedSans"))?;
            assert_eq!(text_system.resolve_font(&cached), expected);
            let expected_cold = if family == ".ZedSans" {
                platform_text_system.font_id(&cached.clone().bold())?
            } else {
                expected
            };
            let (sender, receiver) = mpsc::channel();

            thread::scope(|scope| {
                let backend = platform_text_system.0.read();
                let deadline = Instant::now() + Duration::from_secs(5);
                let cold = scope.spawn(|| text_system.resolve_font(&cached.clone().bold()));
                while !platform_text_system.0.is_locked_exclusive() && Instant::now() < deadline {
                    thread::yield_now();
                }
                let cold_waiting = platform_text_system.0.is_locked_exclusive();
                let warm = scope.spawn(|| sender.send(text_system.resolve_font(&cached)));
                let result =
                    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
                drop(backend);
                let cold_result = cold.join();
                let warm_result = warm.join();

                assert!(cold_waiting);
                assert_eq!(result.expect("cached lookup blocked"), expected);
                assert_eq!(cold_result.expect("cold lookup panicked"), expected_cold);
                warm_result
                    .expect("warm lookup panicked")
                    .expect("receiver dropped");
            });
        }
        Ok(())
    }

    #[test]
    fn adding_fonts_retries_cached_font_failures() -> Result<()> {
        let platform_text_system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
        let text_system = gpui::TextSystem::new(platform_text_system.clone());
        text_system.add_fonts(vec![Cow::Borrowed(IBM_PLEX)])?;
        let original_fallback = platform_text_system.font_id(&gpui::font(".ZedSans"))?;
        let requests = [
            gpui::Font::default(),
            gpui::font("Lilex"),
            gpui::font("Missing Font"),
        ];
        for requested in &requests {
            assert_eq!(text_system.resolve_font(requested), original_fallback);
        }
        assert_eq!(
            text_system.get_font_for_id(original_fallback),
            Some(gpui::font(".ZedSans"))
        );

        text_system.add_fonts(vec![Cow::Borrowed(LILEX)])?;
        for (requested, resolved) in requests.iter().zip([".SystemUIFont", "Lilex", ".ZedMono"]) {
            let installed = platform_text_system.font_id(&gpui::font(resolved))?;
            assert_ne!(installed, original_fallback);
            assert_eq!(text_system.resolve_font(requested), installed);
        }
        Ok(())
    }

    #[test]
    fn font_properties_describe_the_selected_face() -> Result<()> {
        let text_system = text_system()?;
        let regular = gpui::font("IBM Plex Sans");
        let regular_id = text_system.font_id(&regular)?;
        for (weight, style) in [
            (gpui::FontWeight::MEDIUM, gpui::FontStyle::Normal),
            (gpui::FontWeight::BOLD, gpui::FontStyle::Italic),
            (gpui::FontWeight::NORMAL, gpui::FontStyle::Oblique),
        ] {
            let requested = Font {
                weight,
                style,
                ..regular.clone()
            };
            let font_id = text_system.font_id(&requested)?;
            assert_eq!(font_id == regular_id, !cfg!(target_os = "linux") || weight == gpui::FontWeight::NORMAL);
            assert_eq!(
                text_system.font_weight_and_style(font_id)?,
                (gpui::FontWeight::NORMAL, gpui::FontStyle::Normal)
            );
        }
        Ok(())
    }

    fn layout_text(text_system: &CosmicTextSystem, text: &str) -> Result<LineLayout> {
        let font_id = text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let runs = [FontRun {
            len: text.len(),
            font_id,
        }];
        Ok(text_system.layout_line(text, gpui::px(14.0), &runs))
    }

    #[test]
    fn combining_marks_are_positioned_over_their_base() -> Result<()> {
        let text_system = text_system()?;
        let layout = layout_text(&text_system, "v\u{0304}v")?;
        let glyphs = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .collect::<Vec<_>>();
        assert_eq!(glyphs.len(), 3);
        let base = glyphs[0].position;
        let mark = glyphs[1].position;
        let next = glyphs[2].position;
        assert!(mark.x > base.x);
        assert!(
            mark.x < next.x,
            "combining mark positioned after its base: mark.x={:?}, next.x={:?}",
            mark.x,
            next.x
        );
        Ok(())
    }

    /// Mirrors the original crash: mixed-direction text reaching the shaper
    /// through `shape_text`, which only splits lines on `\n`.
    #[test]
    fn shape_text_with_mixed_direction_paragraphs() -> Result<()> {
        let platform_text_system = Arc::new(text_system()?);
        let text_system = Arc::new(gpui::TextSystem::new(platform_text_system));
        let window_text_system = gpui::WindowTextSystem::new(text_system);

        let text: SharedString = "first line\n\u{05d0}\u{001c}A".into();
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font("IBM Plex Sans"),
            ..Default::default()
        }];

        let lines = window_text_system.shape_text(text, gpui::px(14.0), &runs, None, None)?;

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].len(), "\u{05d0}\u{001c}A".len());
        assert!(lines[1].width() > Pixels::ZERO);
        Ok(())
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn reports_graphemes_that_exhaust_font_fallback() -> Result<()> {
        let platform_text_system = Arc::new(text_system()?);
        let dispatcher = gpui::TestDispatcher::new(0);
        let cx =
            gpui::TestAppContext::build_with_text_system(dispatcher, None, platform_text_system);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            let observed = observed.clone();
            cx.on_missing_glyphs(move |missing_glyphs, _| {
                observed.borrow_mut().extend_from_slice(missing_glyphs);
            })
        });
        let text: SharedString = "界".into();

        cx.update(|cx| {
            let text_system = gpui::WindowTextSystem::new(cx.text_system().clone());
            let runs = [gpui::TextRun {
                len: text.len(),
                font: gpui::font("IBM Plex Sans"),
                ..Default::default()
            }];
            text_system.shape_line(text, gpui::px(14.0), &runs, None);
        });
        cx.run_until_parked();

        let observed = observed.borrow();
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].grapheme(), "界");
        assert_eq!(
            observed[0].font_class(),
            gpui::FallbackFontClass::Proportional
        );
        Ok(())
    }

    #[test]
    fn combines_missing_glyphs_from_one_grapheme() -> Result<()> {
        let text_system = text_system()?;
        let font_id = text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let text = "x\u{0301}";
        let runs = [FontRun {
            len: text.len(),
            font_id,
        }];

        let missing_glyphs = text_system
            .0
            .read()
            .missing_glyphs(text, &runs, [0, "x".len()]);

        assert_eq!(missing_glyphs.len(), 1);
        assert_eq!(missing_glyphs[0].grapheme(), text);
        Ok(())
    }

    #[test]
    fn adding_fonts_invalidates_cached_line_layouts() -> Result<()> {
        let platform_text_system = Arc::new(text_system()?);
        let text_system = Arc::new(gpui::TextSystem::new(platform_text_system.clone()));
        let window_text_system = gpui::WindowTextSystem::new(text_system.clone());
        let text: SharedString = "cached text".into();
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font("IBM Plex Sans"),
            ..Default::default()
        }];

        let first_layout = window_text_system.shape_line(text.clone(), gpui::px(14.0), &runs, None);
        let cached_layout =
            window_text_system.shape_line(text.clone(), gpui::px(14.0), &runs, None);
        assert!(std::ptr::eq::<LineLayout>(
            &**first_layout,
            &**cached_layout
        ));
        let loaded_font_count = platform_text_system.0.read().loaded_fonts.len();

        text_system.add_fonts(vec![Cow::Borrowed(LILEX)])?;

        let refreshed_layout = window_text_system.shape_line(text, gpui::px(14.0), &runs, None);
        assert!(!std::ptr::eq::<LineLayout>(
            &**first_layout,
            &**refreshed_layout
        ));
        assert_eq!(
            platform_text_system.0.read().loaded_fonts.len(),
            loaded_font_count
        );
        Ok(())
    }

    #[test]
    fn layout_line_with_mixed_direction_paragraphs() -> Result<()> {
        let text_system = text_system()?;

        for separator in SEPARATORS {
            for text in [
                format!("\u{05d0}{separator}A"),
                format!("A{separator}\u{05d0}"),
            ] {
                let layout = layout_text(&text_system, &text)?;

                assert_eq!(layout.len, text.len(), "{text:?}");
                assert!(layout.width > Pixels::ZERO, "{text:?}");
                assert!(
                    layout.runs.iter().any(|run| !run.glyphs.is_empty()),
                    "{text:?}"
                );
            }
        }

        Ok(())
    }

    #[test]
    fn layout_line_with_separators_at_line_edges() -> Result<()> {
        let text_system = text_system()?;

        for text in [
            "\u{001c}",
            "\u{001c}\u{001c}",
            "\u{001c}\u{05d0}",
            "\u{05d0}\u{001c}",
            "\u{05d0}\u{001c}\u{001c}A",
            "\u{001c}\u{05d0}\u{001c}A\u{001c}",
        ] {
            let layout = layout_text(&text_system, text)?;
            assert_eq!(layout.len, text.len(), "{text:?}");
        }

        Ok(())
    }

    /// Glyph indices must stay absolute and positions ordered across segment
    /// boundaries, otherwise cursor placement and hit testing desync. Uses
    /// single-direction text so visual order matches logical order.
    #[test]
    fn layout_line_keeps_indices_and_positions_ordered_across_paragraphs() -> Result<()> {
        let text_system = text_system()?;
        let text = "ab\u{001c}cd\u{2029}ef";
        let layout = layout_text(&text_system, text)?;

        let glyphs: Vec<_> = layout.runs.iter().flat_map(|run| &run.glyphs).collect();
        assert!(!glyphs.is_empty());

        for glyph in &glyphs {
            assert!(glyph.index < text.len(), "{:?}", glyph.index);
            assert!(text.is_char_boundary(glyph.index), "{:?}", glyph.index);
        }
        for pair in glyphs.windows(2) {
            assert!(pair[0].index < pair[1].index);
            assert!(pair[0].position.x <= pair[1].position.x);
        }

        // Every segment contributes width, so the whole line is wider than its
        // leading paragraph alone.
        assert!(layout.width > layout_text(&text_system, "ab")?.width);
        Ok(())
    }

    /// A font run boundary that does not line up with a paragraph boundary must
    /// still be clipped to the right segments.
    #[test]
    fn layout_line_with_font_run_straddling_a_separator() -> Result<()> {
        let text_system = text_system()?;
        let font_id = text_system.font_id(&gpui::font("IBM Plex Sans"))?;
        let text = "ab\u{001c}\u{05d0}\u{05d1}";

        // The run boundary falls inside the trailing RTL paragraph.
        let runs = [
            FontRun {
                len: "ab\u{001c}\u{05d0}".len(),
                font_id,
            },
            FontRun {
                len: "\u{05d1}".len(),
                font_id,
            },
        ];
        let layout = text_system.layout_line(text, gpui::px(14.0), &runs);

        assert_eq!(layout.len, text.len());
        assert!(layout.width > Pixels::ZERO);
        Ok(())
    }

    /// Lines with no separator take the fast path and must be shaped exactly as
    /// they were before paragraph splitting existed.
    #[test]
    fn layout_line_without_separators_takes_fast_path() -> Result<()> {
        let text_system = text_system()?;

        for text in [
            "hello world",
            "\u{05d0}\u{05d1}\u{05d2}",
            "mixed \u{05d0}\u{05d1}",
        ] {
            assert!(!contains_paragraph_separator(text), "{text:?}");
            let layout = layout_text(&text_system, text)?;
            assert_eq!(layout.len, text.len(), "{text:?}");
            assert!(layout.width > Pixels::ZERO, "{text:?}");
        }

        Ok(())
    }

    /// cosmic-text sums word widths to get a line's width but accumulates glyph
    /// advances to position glyphs, so a trailing zero-advance glyph (here a
    /// zero-width space) can land a few ulps past the width. When that glyph is a
    /// wrap boundary, the row before it extends past the line's width, and hit
    /// testing in that sliver used to panic (ZED-BW8, ZED-75K, ZED-81Z).
    #[test]
    fn index_for_position_past_line_width() -> Result<()> {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(text_system()?)));
        let window_text_system = gpui::WindowTextSystem::new(text_system);
        let text: SharedString = "Warning: this will delete files\u{200b}".into();
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font("IBM Plex Sans"),
            ..Default::default()
        }];
        let lines =
            window_text_system.shape_text(text, gpui::px(14.), &runs, Some(gpui::px(4.)), None)?;
        let line = &lines[0];
        let width = line.unwrapped_layout.width;
        let boundary_glyph = |row: usize| {
            let boundary = line.wrap_boundaries()[row];
            &line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix]
        };
        let row = (1..line.wrap_boundaries().len())
            .find(|row| boundary_glyph(*row).position.x > width)
            .expect("trailing zero-width space should be a wrap boundary past the line width");
        let row_start_x = f32::from(boundary_glyph(row - 1).position.x);
        let row_end = boundary_glyph(row);

        let mut x = f32::from(width) - row_start_x;
        while x + row_start_x < f32::from(width) {
            x = x.next_up();
        }
        assert!(gpui::px(x + row_start_x) < row_end.position.x);

        let line_height = gpui::px(20.);
        let position = gpui::point(gpui::px(x), line_height * row as f32 + gpui::px(1.));
        assert_eq!(
            line.index_for_position(position, line_height),
            Err(row_end.index)
        );
        Ok(())
    }

    #[test]
    fn paragraph_separator_detection() {
        for separator in SEPARATORS {
            assert!(is_paragraph_separator(*separator), "{separator:?}");
            assert!(contains_paragraph_separator(&format!("a{separator}b")));
        }

        for text in [
            "",
            "plain ascii",
            "\u{05d0}",
            "tab\there",
            "emoji \u{1f600}",
        ] {
            assert!(!contains_paragraph_separator(text), "{text:?}");
        }
    }

    #[test]
    fn font_runs_are_clipped_to_segment() {
        let runs = [
            FontRun {
                len: 3,
                font_id: fid(1),
            },
            FontRun {
                len: 4,
                font_id: fid(2),
            },
        ];

        assert_eq!(clip_font_runs(&runs, 0..7).as_slice(), &runs);
        assert_eq!(
            clip_font_runs(&runs, 2..5).as_slice(),
            &[
                FontRun {
                    len: 1,
                    font_id: fid(1)
                },
                FontRun {
                    len: 2,
                    font_id: fid(2)
                },
            ]
        );
        assert_eq!(
            clip_font_runs(&runs, 3..7).as_slice(),
            &[FontRun {
                len: 4,
                font_id: fid(2)
            }]
        );
        assert!(clip_font_runs(&runs, 5..5).is_empty());
    }

    #[test]
    fn primary_wins_over_current_fallback_when_primary_covers() {
        let primary = fid(0);
        let fb = chain(&[1, 2]);
        let covers = |id: FontId, _: char| id == fid(0) || id == fid(1);
        assert_eq!(
            mock_slot("字", RunSlot::Listed(0, 0), primary, &fb, &covers),
            RunSlot::Primary
        );
    }

    #[test]
    fn primary_preferred_over_fallback_when_both_cover() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |_: FontId, _: char| true;
        assert_eq!(mock_slot("字", RunSlot::Primary, primary, &fb, &covers), RunSlot::Primary);
    }

    #[test]
    fn falls_through_chain_in_order() {
        let primary = fid(0);
        let fb = chain(&[1, 2, 3]);
        // only fallback 2 at index 1 covers.
        let covers = |id: FontId, _: char| id == fid(2);
        assert_eq!(
            mock_slot("字", RunSlot::Primary, primary, &fb, &covers),
            RunSlot::Listed(1, 0)
        );
    }

    #[test]
    fn no_coverage_returns_primary() {
        let primary = fid(0);
        let fb = chain(&[1, 2]);
        let covers = |_: FontId, _: char| false;
        // nothing covers. return `None` so the `cosmic-text` built in script
        // fallback can take over during shaping.
        assert_eq!(
            mock_slot("😀", RunSlot::Listed(1, 0), primary, &fb, &covers),
            RunSlot::Primary
        );
    }

    #[test]
    fn empty_chain_always_returns_primary() {
        let primary = fid(0);
        let fb = chain(&[]);
        let covers = |_: FontId, _: char| false;
        assert_eq!(mock_slot("字", RunSlot::Primary, primary, &fb, &covers), RunSlot::Primary);
    }

    #[test]
    fn adjacent_faces_in_one_family_get_distinct_spans() {
        let spans = compute_run_spans("文字", 0, 6, true, |_, cluster| {
            RunSlot::Listed(0, usize::from(cluster == "字"))
        });
        assert_eq!(spans.as_slice(), &[span(0, 3, RunSlot::Listed(0, 0)), span(3, 6, RunSlot::Listed(0, 1))]);
    }

    #[test]
    fn run_spans_with_no_chain_emit_one_primary_span() {
        let text = "hello";
        let spans = compute_run_spans(text, 0, text.len(), false, |_, _| unreachable!());
        assert_eq!(spans.as_slice(), &[span(0, text.len(), RunSlot::Primary)]);
    }

    #[test]
    fn run_spans_use_byte_offsets_for_multibyte_chars() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // primary covers ascii. fallback covers cjk.
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        let text = "a字b";
        let spans = compute_run_spans(text, 0, text.len(), true, |current, cluster| mock_slot(cluster, current, primary, &fb, &covers));
        // '字' is 3 bytes so split is at 1 then 4.
        assert_eq!(
            spans.as_slice(),
            &[
                span(0, 1, RunSlot::Primary),
                span(1, 4, RunSlot::Listed(0, 0)),
                span(4, 5, RunSlot::Primary),
            ]
        );
    }

    #[test]
    fn run_spans_respect_run_offset() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        // outer text has a prefix that is not part of this run.
        let text = "xx字y";
        let run_offset = 2;
        let run_len = text.len() - run_offset;
        let spans = compute_run_spans(text, run_offset, run_len, true, |current, cluster| mock_slot(cluster, current, primary, &fb, &covers));
        assert_eq!(spans.as_slice(), &[span(2, 5, RunSlot::Listed(0, 0)), span(5, 6, RunSlot::Primary)]);
    }

    #[test]
    fn run_spans_keep_combining_marks_with_base_in_fallback() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // primary covers ascii only. fallback covers the base char.
        // combining mark must stay in the fallback span even when fallback
        // does not advertise coverage of it.
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                ch == '\u{0905}'
            }
        };
        // \u{0905} devanagari short a + \u{0902} candrabindu mark.
        let text = "\u{0905}\u{0902}";
        let spans = compute_run_spans(text, 0, text.len(), true, |current, cluster| mock_slot(cluster, current, primary, &fb, &covers));
        assert_eq!(spans.as_slice(), &[span(0, text.len(), RunSlot::Listed(0, 0))]);
    }

    #[test]
    fn run_spans_keep_zwj_inside_emoji_cluster() {
        let primary = fid(0);
        let fb = chain(&[1]);
        // only fallback covers the emoji codepoints. zwj must not split.
        let covers = |id: FontId, ch: char| id == fid(1) && ch != '\u{200D}';
        // family zwj sequence woman zwj girl.
        let text = "\u{1F469}\u{200D}\u{1F467}";
        let spans = compute_run_spans(text, 0, text.len(), true, |current, cluster| mock_slot(cluster, current, primary, &fb, &covers));
        assert_eq!(spans.as_slice(), &[span(0, text.len(), RunSlot::Listed(0, 0))]);
    }

    #[test]
    fn run_spans_collapse_adjacent_same_slot() {
        let primary = fid(0);
        let fb = chain(&[1]);
        let covers = |id: FontId, ch: char| {
            if id == primary {
                ch.is_ascii()
            } else {
                !ch.is_ascii()
            }
        };
        let text = "字字字";
        let spans = compute_run_spans(text, 0, text.len(), true, |current, cluster| mock_slot(cluster, current, primary, &fb, &covers));
        assert_eq!(spans.as_slice(), &[span(0, text.len(), RunSlot::Listed(0, 0))]);
    }

    #[test]
    fn run_spans_split_uncovered_clusters_without_a_list() {
        let text = "a字\u{fe00}字b";
        let spans = compute_run_spans(text, 0, text.len(), true, |_, cluster| {
            choose_run_slot(cluster, true, |ch| ch.is_ascii(), |_| None)
        });
        assert_eq!(spans.as_slice(), &[
            span(0, 1, RunSlot::Primary),
            span(1, text.len() - 1, RunSlot::Automatic),
            span(text.len() - 1, text.len(), RunSlot::Primary),
        ]);
    }

    #[test]
    fn run_spans_empty_run_returns_no_spans() {
        let spans = compute_run_spans("anything", 3, 0, true, |_, _| unreachable!());
        assert!(spans.is_empty());
    }
}
