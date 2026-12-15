//! Bounded CPU tiles for COLR glyphs and their monochrome outlines.

use skrifa::{
    GlyphId, MetadataProvider,
    color::{Brush, Color, ColorGlyphFormat, ColorPainter, CompositeMode, Extend, Transform},
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, OutlineGlyphCollection, OutlineGlyphFormat, OutlinePen},
    raw::{
        FontRef, TableProvider,
        tables::{
            colr::{Colr, Paint as Node},
            glyf::{Glyf, Glyph},
            loca::Loca,
        },
        types::BoundingBox,
    },
};
use swash::scale::image::{Content, Image};
use tiny_skia::{BlendMode, FillRule, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect, Transform as Matrix};

use super::glyph_tile::{RectTile, has_color_ink, tile_pixels};
const MAX_SCRATCH: usize = 16 * 1024 * 1024;
const MAX_TILE_WORK: usize = 32 * 1024 * 1024;
const MAX_OPS: usize = 16 * 1024;
const MAX_PATH_POINTS: usize = 64 * 1024;
const MAX_STOPS: usize = 64;
const MAX_TOTAL_STOPS: usize = 16 * 1024;
const MAX_DEPTH: usize = 32;

pub(super) fn render(font: &FontRef<'_>, coords: &[i16], gid: u16, ppem: f32) -> Option<Image> {
    render_format(font, coords, gid.into(), ppem, ColorGlyphFormat::ColrV1)
        .or_else(|| render_format(font, coords, gid.into(), ppem, ColorGlyphFormat::ColrV0))
}

fn render_format(
    font: &FontRef<'_>,
    coords: &[i16],
    gid: GlyphId,
    ppem: f32,
    format: ColorGlyphFormat,
) -> Option<Image> {
    let scale = font_scale(font, ppem)?;
    let color = font.color_glyphs().get_with_format(gid, format)?;
    let colr = font.colr().ok()?;
    let palettes = font.color_palettes();
    let palette = palettes.get(0)?;
    // Bound the expanded raw graph before entering callbacks that cannot abort traversal.
    // Restrict clip outlines to glyf so component expansion can also be checked first.
    let mut preflight = Preflight {
        colr: &colr,
        outlines: OutlineBudget::new(font)?,
        ops_left: MAX_OPS,
        stops_left: MAX_TOTAL_STOPS,
        palette_len: palette.colors().len(),
    };
    match format {
        ColorGlyphFormat::ColrV1 => preflight.base(gid, 0, 1)?,
        ColorGlyphFormat::ColrV0 => preflight.legacy(gid)?,
    }

    let coords: Vec<_> = coords.iter().copied().map(NormalizedCoord::from_bits).collect();
    let location = LocationRef::new(&coords);
    let mut list = DisplayList::new(font.outline_glyphs(), location, palette.colors(), scale);
    color.paint(location, &mut list).ok()?;
    let measured = list.bounds?;
    if list.failed || list.transforms.len() != 1 || !list.clips.is_empty() || list.layers != 0 {
        return None;
    }
    let bounds = if let Some(b) = color.bounding_box(location, Size::new(ppem)) {
        Rect::from_ltrb(b.x_min, -b.y_max, b.x_max, -b.y_min)?
    } else {
        measured
    };
    let tile = RectTile::from_bounds(bounds)?;
    let pixels = tile_pixels(tile.width, tile.height)?;
    // Allow for display-list capacity, expanded quadratic outlines, and the
    // resolved stop vectors as well as all simultaneously live raster surfaces.
    let list_bytes = list.ops.capacity() * std::mem::size_of::<Op>()
        + (MAX_PATH_POINTS - preflight.outlines.points_left) * 64
        + (MAX_TOTAL_STOPS - preflight.stops_left) * 32;
    if pixels.checked_mul(list.live_bytes_per_pixel)?.checked_add(list_bytes)? > MAX_SCRATCH
        || pixels.checked_mul(list.tile_ops)? > MAX_TILE_WORK
    {
        return None;
    }
    let mut raster = Raster::new(&tile)?;
    for op in list.ops {
        raster.apply(op)?;
    }
    let mut data = raster.layers.pop()?.pixmap.take();
    if !has_color_ink(&data) {
        return None;
    }
    for p in data.chunks_exact_mut(4) {
        // COLR blends premultiplied RGB in linear light. The atlas expects straight sRGB.
        let alpha = p[3];
        for component in &mut p[..3] {
            *component = if alpha == 0 {
                0
            } else {
                (linear_to_srgb(f32::from((*component).min(alpha)) / f32::from(alpha)) * 255.).round() as u8
            };
        }
    }
    Some(Image { content: Content::Color, placement: tile.into(), data, ..Default::default() })
}

fn font_scale(font: &FontRef<'_>, ppem: f32) -> Option<f32> {
    let scale = ppem / f32::from(font.head().ok()?.units_per_em());
    (scale.is_finite() && scale > 0.).then_some(scale)
}

pub(super) fn has_postscript_outlines(font: &FontRef<'_>) -> bool {
    matches!(font.outline_glyphs().format(), Some(OutlineGlyphFormat::Cff | OutlineGlyphFormat::Cff2))
}

// Color faces can have empty base outlines. Measure and rasterize real ink
// within the same limits as color layers, without Swash's implicit bitmap path.
pub(super) fn render_outline(
    font: &FontRef<'_>,
    coords: &[i16],
    gid: u16,
    ppem: f32,
    offset: (f32, f32),
) -> Option<Image> {
    let gid = GlyphId::from(gid);
    let scale = font_scale(font, ppem)?;
    OutlineBudget::new(font)?.outline(gid, 0, 1)?;
    let coords: Vec<_> = coords.iter().copied().map(NormalizedCoord::from_bits).collect();
    let matrix = Matrix::from_row(scale, 0., 0., -scale, offset.0, offset.1);
    let path = glyph_path(&font.outline_glyphs(), LocationRef::new(&coords), gid, matrix)??;
    let tile = RectTile::from_bounds(path.bounds())?;
    let mask = path_mask(&tile, &path)?;
    Some(Image { content: Content::Mask, placement: tile.into(), data: mask.data().to_vec(), ..Default::default() })
}

struct Preflight<'a> {
    colr: &'a Colr<'a>,
    outlines: OutlineBudget<'a>,
    palette_len: usize,
    ops_left: usize,
    stops_left: usize,
}

impl Preflight<'_> {
    fn legacy(&mut self, gid: GlyphId) -> Option<()> {
        let layers = self.colr.v0_base_glyph(gid).ok()??;
        self.ops_left = self.ops_left.checked_sub(layers.len().checked_mul(3)?)?;
        for index in layers {
            let (gid, palette) = self.colr.v0_layer(index).ok()?;
            self.palette(palette)?;
            self.outlines.outline(gid.into(), 0, 1)?;
        }
        Some(())
    }

    fn base(&mut self, gid: GlyphId, depth: usize, cost: usize) -> Option<()> {
        self.colr.v1_clip_box(gid).ok()?;
        self.node(self.colr.v1_base_glyph(gid).ok()??.0, depth, cost, false)
    }

    fn palette(&self, index: u16) -> Option<()> {
        // The sprite path cannot supply the span foreground (palette index 0xFFFF).
        (usize::from(index) < self.palette_len).then_some(())
    }

    fn node(&mut self, node: Node<'_>, depth: usize, cost: usize, inside_glyph: bool) -> Option<()> {
        if depth >= MAX_DEPTH {
            return None;
        }
        self.ops_left = self.ops_left.checked_sub(cost)?;
        let mut child = |node| self.node(node, depth + 1, cost, inside_glyph);
        macro_rules! gradient {
            ($p:expr) => {{
                let line = $p.color_line().ok()?;
                if line.num_stops() == 0
                    || usize::from(line.num_stops()) > MAX_STOPS
                    || line.extend() == Extend::Unknown
                {
                    return None;
                }
                self.stops_left =
                    self.stops_left.checked_sub((usize::from(line.num_stops()) + 1).checked_mul(cost)?)?;
                for stop in line.color_stops() {
                    self.palette(stop.palette_index())?;
                }
                Some(())
            }};
        }
        match node {
            Node::ColrLayers(p) if !inside_glyph => {
                for i in 0..usize::from(p.num_layers()) {
                    let layer = (p.first_layer_index() as usize).checked_add(i)?;
                    self.node(self.colr.v1_layer(layer).ok()?.0, depth + 1, cost, false)?;
                }
                Some(())
            }
            Node::ColrGlyph(p) if !inside_glyph => self.base(p.glyph_id().into(), depth + 1, cost),
            Node::Glyph(p) => {
                self.outlines.outline(p.glyph_id().into(), 0, cost)?;
                // Skrifa can traverse the child twice when a clip or a layer breaks its
                // fill_glyph optimization. Charge both visits. A branch/reference before
                // that barrier could emit speculative fills; decline that graph instead.
                self.node(p.paint().ok()?, depth + 1, cost.checked_mul(2)?, true)
            }
            Node::Composite(p) => {
                blend_mode(p.composite_mode())?;
                self.node(p.backdrop_paint().ok()?, depth + 1, cost, false)?;
                self.node(p.source_paint().ok()?, depth + 1, cost, false)
            }
            Node::Solid(p) => self.palette(p.palette_index()),
            Node::VarSolid(p) => self.palette(p.palette_index()),
            Node::LinearGradient(p) => {
                let cross = |x, y, x2, y2| i64::from(x) * i64::from(y2) - i64::from(y) * i64::from(x2);
                let delta = |a: skrifa::raw::types::FWord, b: skrifa::raw::types::FWord| {
                    i32::from(a.to_i16()) - i32::from(b.to_i16())
                };
                if cross(delta(p.x1(), p.x0()), delta(p.y1(), p.y0()), delta(p.x2(), p.x0()), delta(p.y2(), p.y0()))
                    == 0
                {
                    // Skrifa replaces a degenerate linear gradient with its first stop.
                    return None;
                }
                gradient!(p)
            }
            // Variation deltas can make the linear geometry degenerate, which
            // Skrifa would also silently replace with one solid stop.
            Node::VarLinearGradient(_) => None,
            Node::RadialGradient(p) => gradient!(p),
            Node::VarRadialGradient(p) => gradient!(p),
            Node::Transform(p) => child(p.paint().ok()?),
            Node::VarTransform(p) => child(p.paint().ok()?),
            Node::Translate(p) => child(p.paint().ok()?),
            Node::VarTranslate(p) => child(p.paint().ok()?),
            Node::Scale(p) => child(p.paint().ok()?),
            Node::VarScale(p) => child(p.paint().ok()?),
            Node::ScaleAroundCenter(p) => child(p.paint().ok()?),
            Node::VarScaleAroundCenter(p) => child(p.paint().ok()?),
            Node::ScaleUniform(p) => child(p.paint().ok()?),
            Node::VarScaleUniform(p) => child(p.paint().ok()?),
            Node::ScaleUniformAroundCenter(p) => child(p.paint().ok()?),
            Node::VarScaleUniformAroundCenter(p) => child(p.paint().ok()?),
            Node::Rotate(p) => child(p.paint().ok()?),
            Node::VarRotate(p) => child(p.paint().ok()?),
            Node::RotateAroundCenter(p) => child(p.paint().ok()?),
            Node::VarRotateAroundCenter(p) => child(p.paint().ok()?),
            Node::Skew(p) => child(p.paint().ok()?),
            Node::VarSkew(p) => child(p.paint().ok()?),
            Node::SkewAroundCenter(p) => child(p.paint().ok()?),
            Node::VarSkewAroundCenter(p) => child(p.paint().ok()?),
            _ => None,
        }
    }
}

struct OutlineBudget<'a> {
    glyf: Glyf<'a>,
    loca: Loca<'a>,
    ops_left: usize,
    points_left: usize,
}

impl<'a> OutlineBudget<'a> {
    fn new(font: &FontRef<'a>) -> Option<Self> {
        Some(Self {
            glyf: font.glyf().ok()?,
            loca: font.loca(None).ok()?,
            ops_left: MAX_OPS,
            points_left: MAX_PATH_POINTS,
        })
    }

    fn outline(&mut self, gid: GlyphId, depth: usize, cost: usize) -> Option<()> {
        if depth >= MAX_DEPTH {
            return None;
        }
        self.ops_left = self.ops_left.checked_sub(cost)?;
        match self.loca.get_glyf(gid, &self.glyf).ok()? {
            Some(Glyph::Simple(glyph)) => {
                self.points_left = self.points_left.checked_sub(glyph.num_points().checked_mul(cost)?)?;
            }
            Some(Glyph::Composite(glyph)) => {
                for (id, _) in glyph.component_glyphs_and_flags() {
                    self.outline(id.into(), depth + 1, cost)?;
                }
            }
            None => {}
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
enum ClipBounds {
    Unbounded,
    Empty,
    Rect(Rect),
}

struct DisplayList<'a> {
    outlines: OutlineGlyphCollection<'a>,
    location: LocationRef<'a>,
    palette: &'a [Color],
    transforms: Vec<Matrix>,
    clips: Vec<ClipBounds>,
    layers: usize,
    live_bytes_per_pixel: usize,
    tile_ops: usize,
    ops: Vec<Op>,
    bounds: Option<Rect>,
    failed: bool,
}

enum Op {
    Clip(Option<Path>),
    Unclip,
    Layer,
    Merge(BlendMode),
    Fill(Fill),
}

impl<'a> DisplayList<'a> {
    fn new(outlines: OutlineGlyphCollection<'a>, location: LocationRef<'a>, palette: &'a [Color], scale: f32) -> Self {
        Self {
            outlines,
            location,
            palette,
            transforms: vec![Matrix::from_scale(scale, -scale)],
            clips: Vec::new(),
            layers: 0,
            live_bytes_per_pixel: 4,
            tile_ops: 0,
            ops: Vec::new(),
            bounds: None,
            failed: false,
        }
    }

    fn matrix(&self) -> Matrix {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn add(&mut self, op: Op) {
        if self.ops.len() >= MAX_OPS || self.clips.len() > MAX_DEPTH || self.layers > MAX_DEPTH {
            self.failed = true;
            return;
        }
        self.live_bytes_per_pixel = self.live_bytes_per_pixel.max(4 * (1 + self.layers) + self.clips.len() + 1);
        self.ops.push(op);
    }

    fn clip(&mut self, path: Option<Path>) {
        let bounds = match (self.clips.last(), path.as_ref()) {
            (Some(ClipBounds::Empty), _) | (_, None) => None,
            (Some(ClipBounds::Rect(r)), Some(p)) => r.intersect(&p.bounds()),
            (_, Some(p)) => Some(p.bounds()),
        };
        self.clips.push(bounds.map_or(ClipBounds::Empty, ClipBounds::Rect));
        self.tile_ops += 1;
        self.add(Op::Clip(path));
    }
}

impl ColorPainter for DisplayList<'_> {
    fn push_transform(&mut self, t: Transform) {
        if self.failed {
            return;
        }
        let matrix = self.matrix().pre_concat(Matrix::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy));
        self.failed = !matrix.is_finite() || self.transforms.len() >= MAX_DEPTH;
        self.transforms.push(matrix);
    }

    fn pop_transform(&mut self) {
        if !self.failed {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        if self.failed {
            return;
        }
        if let Some(path) = glyph_path(&self.outlines, self.location, glyph_id, self.matrix()) {
            self.clip(path);
        } else {
            self.failed = true;
        }
    }

    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        if self.failed {
            return;
        }
        let Some(rect) = Rect::from_ltrb(b.x_min, b.y_min, b.x_max, b.y_max) else {
            self.failed = true;
            return;
        };
        let matrix = self.matrix();
        let mut pen = PathPen { matrix, path: PathBuilder::new(), valid: true };
        pen.move_to(rect.left(), rect.top());
        pen.line_to(rect.right(), rect.top());
        pen.line_to(rect.right(), rect.bottom());
        pen.line_to(rect.left(), rect.bottom());
        pen.close();
        if pen.valid {
            self.clip(pen.path.finish());
        } else {
            self.failed = true;
        }
    }

    fn pop_clip(&mut self) {
        if self.failed {
            return;
        }
        self.clips.pop();
        self.add(Op::Unclip);
    }

    fn fill(&mut self, brush: Brush<'_>) {
        if self.failed {
            return;
        }
        match self.clips.last().unwrap_or(&ClipBounds::Unbounded) {
            ClipBounds::Unbounded => {
                self.failed = true;
                return;
            }
            ClipBounds::Empty => return,
            ClipBounds::Rect(r) => {
                self.bounds = self.bounds.map_or(Some(*r), |b| {
                    Rect::from_ltrb(
                        b.left().min(r.left()),
                        b.top().min(r.top()),
                        b.right().max(r.right()),
                        b.bottom().max(r.bottom()),
                    )
                })
            }
        }
        if let Some(fill) = Fill::new(brush, self.palette, self.matrix()) {
            self.tile_ops += 1;
            self.add(Op::Fill(fill));
        } else {
            self.failed = true;
        }
    }

    fn push_layer(&mut self, _: CompositeMode) {
        if self.failed {
            return;
        }
        self.layers += 1;
        self.add(Op::Layer);
    }

    fn pop_layer_with_mode(&mut self, mode: CompositeMode) {
        if self.failed {
            return;
        }
        if let (Some(depth), Some(mode)) = (self.layers.checked_sub(1), blend_mode(mode)) {
            self.layers = depth;
            self.tile_ops += 1;
            self.add(Op::Merge(mode));
        } else {
            self.failed = true;
        }
    }
}

fn glyph_path(
    outlines: &OutlineGlyphCollection<'_>,
    location: LocationRef<'_>,
    gid: GlyphId,
    matrix: Matrix,
) -> Option<Option<Path>> {
    let mut pen = PathPen { matrix, path: PathBuilder::new(), valid: true };
    outlines.get(gid)?.draw(DrawSettings::unhinted(Size::unscaled(), location), &mut pen).ok()?;
    pen.valid.then(|| pen.path.finish())
}

fn path_mask(tile: &RectTile, path: &Path) -> Option<Mask> {
    let mut mask = Mask::new(tile.width, tile.height)?;
    mask.fill_path(path, FillRule::Winding, true, Matrix::from_translate(-tile.left as f32, -tile.top as f32));
    Some(mask)
}

struct PathPen {
    matrix: Matrix,
    path: PathBuilder,
    valid: bool,
}

impl PathPen {
    fn map<const N: usize>(&mut self, points: [(f32, f32); N]) -> [tiny_skia::Point; N] {
        let mut points = points.map(|(x, y)| tiny_skia::Point::from_xy(x, y));
        self.matrix.map_points(&mut points);
        // Limit device coordinates before handing them to the scan converter.
        self.valid &=
            points.iter().all(|p| p.x.abs() <= 16_384.0 && p.y.abs() <= 16_384.0) && self.path.len() < MAX_PATH_POINTS;
        points
    }
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let [p] = self.map([(x, y)]);
        if self.valid {
            self.path.move_to(p.x, p.y);
        }
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let [p] = self.map([(x, y)]);
        if self.valid {
            self.path.line_to(p.x, p.y);
        }
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let [c, p] = self.map([(cx, cy), (x, y)]);
        if self.valid {
            self.path.quad_to(c.x, c.y, p.x, p.y);
        }
    }
    fn curve_to(&mut self, cx: f32, cy: f32, dx: f32, dy: f32, x: f32, y: f32) {
        let [c, d, p] = self.map([(cx, cy), (dx, dy), (x, y)]);
        if self.valid {
            self.path.cubic_to(c.x, c.y, d.x, d.y, p.x, p.y);
        }
    }
    fn close(&mut self) {
        if self.valid {
            self.path.close();
        }
    }
}

struct Layer {
    clip_base: usize,
    pixmap: Pixmap,
}

struct Raster<'a> {
    tile: &'a RectTile,
    clips: Vec<Mask>,
    layers: Vec<Layer>,
}

impl<'a> Raster<'a> {
    fn new(tile: &'a RectTile) -> Option<Self> {
        let pixmap = Pixmap::new(tile.width, tile.height)?;
        Some(Self { tile, clips: Vec::new(), layers: vec![Layer { clip_base: 0, pixmap }] })
    }

    fn apply(&mut self, op: Op) -> Option<()> {
        let layer = self.layers.last_mut()?;
        let local_clip = self.clips[layer.clip_base..].last();
        let (width, height) = (self.tile.width, self.tile.height);
        match op {
            Op::Clip(path) => {
                let mut mask =
                    if let Some(path) = &path { path_mask(self.tile, path)? } else { Mask::new(width, height)? };
                if let Some(previous) = local_clip.filter(|_| path.is_some()) {
                    for (a, &b) in mask.data_mut().iter_mut().zip(previous.data()) {
                        *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
                    }
                }
                self.clips.push(mask);
            }
            Op::Unclip => {
                self.clips.pop()?;
            }
            Op::Layer => self.layers.push(Layer { clip_base: self.clips.len(), pixmap: Pixmap::new(width, height)? }),
            Op::Merge(blend_mode) => {
                let source = self.layers.pop()?;
                let target = self.layers.last_mut()?;
                // Skrifa emits the backdrop in an isolated group, then merges
                // the source into it. Only the finished group gets the parent clip.
                let clip = self.clips[target.clip_base..source.clip_base].last();
                let paint = PixmapPaint { blend_mode, ..Default::default() };
                target.pixmap.draw_pixmap(0, 0, source.pixmap.as_ref(), &paint, Matrix::identity(), clip);
            }
            Op::Fill(Fill::Solid(color)) => {
                let mut paint = Paint::default();
                paint.set_color(color);
                layer.pixmap.fill_rect(
                    Rect::from_xywh(0., 0., width as f32, height as f32)?,
                    &paint,
                    Matrix::identity(),
                    local_clip,
                );
            }
            Op::Fill(Fill::Gradient(gradient)) => {
                for (i, p) in layer.pixmap.data_mut().chunks_exact_mut(4).enumerate() {
                    let coverage = local_clip.map_or(255, |mask| mask.data()[i]);
                    if coverage == 0 {
                        continue;
                    }
                    let pixel = tiny_skia::Point::from_xy(
                        self.tile.left as f32 + (i % width as usize) as f32 + 0.5,
                        self.tile.top as f32 + (i / width as usize) as f32 + 0.5,
                    );
                    if let Some(color) = gradient.sample(pixel) {
                        let coverage = f32::from(coverage) / 255.0;
                        let remaining = 1.0 - color[3] * coverage;
                        for (channel, src) in p.iter_mut().zip(color) {
                            *channel = (src * coverage * 255.0 + f32::from(*channel) * remaining).round() as u8;
                        }
                    }
                }
            }
        }
        Some(())
    }
}

fn blend_mode(mode: CompositeMode) -> Option<BlendMode> {
    Some(match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Src => BlendMode::Source,
        CompositeMode::Dest => BlendMode::Destination,
        CompositeMode::SrcOver => BlendMode::SourceOver,
        CompositeMode::DestOver => BlendMode::DestinationOver,
        CompositeMode::SrcIn => BlendMode::SourceIn,
        CompositeMode::DestIn => BlendMode::DestinationIn,
        CompositeMode::SrcOut => BlendMode::SourceOut,
        CompositeMode::DestOut => BlendMode::DestinationOut,
        CompositeMode::SrcAtop => BlendMode::SourceAtop,
        CompositeMode::DestAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => return None,
    })
}

enum Fill {
    Solid(tiny_skia::Color),
    Gradient(Gradient),
}

fn srgb_to_linear(s: f32) -> f32 {
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

fn color(palette: &[Color], index: u16, opacity: f32) -> Option<tiny_skia::Color> {
    let color = palette.get(usize::from(index))?;
    let channel = |n| f32::from(n) / 255.0;
    tiny_skia::Color::from_rgba(
        srgb_to_linear(channel(color.red())),
        srgb_to_linear(channel(color.green())),
        srgb_to_linear(channel(color.blue())),
        channel(color.alpha()) * opacity.clamp(0.0, 1.0),
    )
}

impl Fill {
    fn new(brush: Brush<'_>, palette: &[Color], matrix: Matrix) -> Option<Self> {
        let (geometry, stops, extend) = match brush {
            Brush::Solid { palette_index, alpha } => return Some(Self::Solid(color(palette, palette_index, alpha)?)),
            Brush::LinearGradient { p0, p1, color_stops, extend } => {
                (Geometry::Linear { start: (p0.x, p0.y), delta: (p1.x - p0.x, p1.y - p0.y) }, color_stops, extend)
            }
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => (
                Geometry::Radial { start: (c0.x, c0.y), delta: (c1.x - c0.x, c1.y - c0.y), radius: r0, dr: r1 - r0 },
                color_stops,
                extend,
            ),
            Brush::SweepGradient { .. } => return None,
        };
        let mut resolved = Vec::with_capacity(stops.len());
        for stop in stops {
            let c = color(palette, stop.palette_index, stop.alpha)?.premultiply();
            if !stop.offset.is_finite() {
                return None;
            }
            resolved.push((stop.offset, [c.red(), c.green(), c.blue(), c.alpha()]));
        }
        if resolved.is_empty() || resolved.len() > MAX_STOPS + 1 {
            return None;
        }
        if let Geometry::Linear { delta: (x, y), .. } = geometry
            && (x == 0. && y == 0. || !x.is_finite() || !y.is_finite())
        {
            return None;
        }
        let inverse = matrix.invert().filter(Matrix::is_finite)?;
        Some(Self::Gradient(Gradient { inverse, geometry, stops: resolved, extend }))
    }
}

struct Gradient {
    inverse: Matrix,
    geometry: Geometry,
    stops: Vec<(f32, [f32; 4])>,
    extend: Extend,
}

impl Gradient {
    fn sample(&self, point: tiny_skia::Point) -> Option<[f32; 4]> {
        let mut points = [point];
        self.inverse.map_points(&mut points);
        let t = self.geometry.parameter(points[0].x, points[0].y)?;
        if !t.is_finite() {
            return None;
        }
        let t = match self.extend {
            Extend::Pad => t.clamp(0.0, 1.0),
            Extend::Repeat => t.rem_euclid(1.0),
            Extend::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
            _ => return None,
        } as f32;
        let i = self.stops.partition_point(|(offset, _)| *offset <= t);
        let (a, ca) = self.stops[i.saturating_sub(1)];
        match self.stops.get(i).copied() {
            Some((b, cb)) if i != 0 => {
                let f = (t - a) / (b - a);
                Some(std::array::from_fn(|j| ca[j] + f * (cb[j] - ca[j])))
            }
            _ => Some(ca),
        }
    }
}

enum Geometry {
    Linear { start: (f32, f32), delta: (f32, f32) },
    Radial { start: (f32, f32), delta: (f32, f32), radius: f32, dr: f32 },
}

impl Geometry {
    fn parameter(&self, x: f32, y: f32) -> Option<f64> {
        let (start, delta) = match *self {
            Self::Linear { start, delta } | Self::Radial { start, delta, .. } => (start, delta),
        };
        let (x, y) = (f64::from(x) - f64::from(start.0), f64::from(y) - f64::from(start.1));
        let (dx, dy) = (f64::from(delta.0), f64::from(delta.1));
        let dot = x * dx + y * dy;
        let length_squared = dx * dx + dy * dy;
        let Self::Radial { radius, dr, .. } = *self else {
            return Some(dot / length_squared);
        };
        let (r, dr) = (f64::from(radius), f64::from(dr));
        // |P - (C0 + t*dC)|² = (r0 + t*dr)². The largest root with a
        // positive radius is the first circle seen when drawing from +infinity.
        let a = length_squared - dr * dr;
        let b = -2.0 * (dot + r * dr);
        let c = x * x + y * y - r * r;
        let valid = |t: f64| t.is_finite() && r + t * dr > 0.0;
        if a == 0.0 {
            let t = -c / b;
            return valid(t).then_some(t);
        }
        let discriminant = b * b - 4.0 * a * c;
        if discriminant < 0.0 {
            return None;
        }
        let q = -0.5 * (b + discriminant.sqrt().copysign(b));
        let t1 = q / a;
        let t2 = if q == 0.0 { t1 } else { c / q };
        [t1, t2].into_iter().filter(|&t| valid(t)).max_by(f64::total_cmp)
    }
}
