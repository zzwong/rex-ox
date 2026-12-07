//! Allocation limits shared by the Linux color glyph sources.

use swash::{scale::image::Image, zeno::Placement};

pub(super) const MAX_SIDE: u32 = 1024;

pub(super) fn tile_pixels(width: u32, height: u32) -> Option<usize> {
    (width != 0 && height != 0 && width <= MAX_SIDE && height <= MAX_SIDE).then(|| width as usize * height as usize)
}

impl From<RectTile> for Placement {
    fn from(tile: RectTile) -> Self {
        Self { left: tile.left, top: -tile.top, width: tile.width, height: tile.height }
    }
}

pub(super) struct RectTile {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl RectTile {
    pub fn from_bounds(bounds: tiny_skia::Rect) -> Option<Self> {
        let left = bounds.left().floor();
        let top = bounds.top().floor();
        let width = (bounds.right().ceil() - left) as u32;
        let height = (bounds.bottom().ceil() - top) as u32;
        tile_pixels(width, height)?;
        Some(Self { left: left as i32, top: top as i32, width, height })
    }
}

pub(super) fn scale_placement(p: Placement, scale: f32) -> Option<Placement> {
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let left = (p.left as f32 * scale).round();
    let top = (p.top as f32 * scale).round();
    let width = (p.width as f32 * scale).round().max(1.);
    let height = (p.height as f32 * scale).round().max(1.);
    // GPUI uses signed device pixels and negates the top bearing.
    if left.abs().max(top.abs()).max(width).max(height) >= i32::MAX as f32 {
        return None;
    }
    Some(Placement { left: left as i32, top: top as i32, width: width as u32, height: height as u32 })
}

/// Resample within the texture budget. The caller keeps the sprite placement separately.
pub(super) fn resample_color(mut image: Image, scale: f32) -> Option<Image> {
    let p = image.placement;
    tile_pixels(p.width, p.height)?;
    let placement = scale_placement(p, scale.min(MAX_SIDE as f32 / p.width.max(p.height) as f32))?;
    let (width, height) = (placement.width, placement.height);
    let len = tile_pixels(width, height)? * 4;
    if (width, height) != (p.width, p.height) {
        let mut data = vec![0; len];
        for y in 0..height {
            let (y0, y1, fy) = taps(y, height, p.height);
            for x in 0..width {
                let (x0, x1, fx) = taps(x, width, p.width);
                let mut rgba = [0.; 4];
                for (sx, sy, weight) in [
                    (x0, y0, (1. - fx) * (1. - fy)),
                    (x1, y0, fx * (1. - fy)),
                    (x0, y1, (1. - fx) * fy),
                    (x1, y1, fx * fy),
                ] {
                    let src = (sy * p.width + sx) as usize * 4;
                    let pixel = &image.data[src..][..4];
                    let alpha = weight * f32::from(pixel[3]);
                    for c in 0..3 {
                        rgba[c] += alpha * f32::from(pixel[c]);
                    }
                    rgba[3] += alpha;
                }
                let dst = (y * width + x) as usize * 4;
                let alpha = rgba[3].round() as u8;
                if alpha > 0 {
                    for c in 0..3 {
                        data[dst + c] = (rgba[c] / rgba[3]).round() as u8;
                    }
                    data[dst + 3] = alpha;
                }
            }
        }
        if !has_color_ink(&data) {
            // Very small tiles can land between thin strokes.
            let pixel = image.data.chunks_exact(4).max_by_key(|p| p[3]).filter(|p| p[3] > 0)?;
            data[..4].copy_from_slice(pixel);
        }
        image.data = data;
    }
    image.placement = placement;
    Some(image)
}

fn taps(at: u32, dest: u32, source: u32) -> (u32, u32, f32) {
    let center = ((at as f32 + 0.5) * source as f32 / dest as f32 - 0.5).clamp(0., (source - 1) as f32);
    let left = center as u32;
    (left, (left + 1).min(source - 1), center - left as f32)
}

pub(super) fn has_color_ink(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4).any(|p| p[3] != 0)
}
