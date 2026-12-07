//! Linux color strikes. Inspect encoded bytes and both tile sizes before decoding.

use std::io::Cursor;

use skrifa::{
    GlyphId,
    bitmap::{BitmapData, BitmapFormat, BitmapStrikes},
    raw::{FontRef, TableProvider, types::Tag},
};
use swash::{
    scale::image::{Content, Image},
    zeno::Placement,
};

use super::glyph_tile::{has_color_ink, resample_color, tile_pixels};

const MAX_STRIKES: usize = 128;
const MAX_ENCODED_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECODER_BYTES: usize = 8 * 1024 * 1024;

struct Strike<'a> {
    data: BitmapData<'a>,
    ppem: f32,
    placement: Placement,
}

pub(super) fn render(font: &FontRef<'_>, gid: u16, ppem: f32) -> Option<Image> {
    if !ppem.is_finite() || ppem <= 0. {
        return None;
    }
    let gid = GlyphId::from(gid);
    let strike = if let Ok(sbix) = font.sbix() {
        sbix.strikes()
            .iter()
            .take(MAX_STRIKES)
            .filter_map(|strike| {
                let strike = strike.ok()?;
                let glyph = strike.glyph_data(gid).ok()??;
                let png = if glyph.graphic_type() == Tag::new(b"dupe") {
                    let target = u16::from_be_bytes(glyph.data().try_into().ok()?);
                    strike.glyph_data(target.into()).ok()??
                } else {
                    glyph.clone()
                };
                if png.graphic_type() != Tag::new(b"png ") {
                    return None;
                }
                let (width, height) = png_size(png.data())?;
                Some(Strike {
                    data: BitmapData::Png(png.data()),
                    ppem: strike.ppem().into(),
                    placement: Placement {
                        width,
                        height,
                        left: glyph.origin_offset_x().into(),
                        top: i32::from(glyph.origin_offset_y()) + height as i32,
                    },
                })
            })
            .min_by_key(|s| strike_order(s.ppem, ppem))
    } else {
        BitmapStrikes::with_format(font, BitmapFormat::Cbdt)?
            .iter()
            .take(MAX_STRIKES)
            .filter_map(|strike| {
                let glyph = strike.get(gid)?;
                let (width, height) = match glyph.data {
                    BitmapData::Png(bytes) => png_size(bytes)?,
                    BitmapData::Bgra(_) => (glyph.width, glyph.height),
                    BitmapData::Mask(_) => return None,
                };
                Some(Strike {
                    data: glyph.data,
                    ppem: glyph.ppem_y,
                    placement: Placement {
                        width,
                        height,
                        left: glyph.inner_bearing_x as i32,
                        top: glyph.inner_bearing_y as i32,
                    },
                })
            })
            .min_by_key(|s| strike_order(s.ppem, ppem))
    }?;
    let p = strike.placement;
    let scale = ppem / strike.ppem;
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let pixels = tile_pixels(p.width, p.height)?;
    tile_pixels((p.width as f32 * scale).round().max(1.) as u32, (p.height as f32 * scale).round().max(1.) as u32)?;
    let data = match strike.data {
        BitmapData::Png(bytes) => decode_png(bytes, pixels)?,
        BitmapData::Bgra(bytes) => {
            if bytes.len() != pixels * 4 {
                return None;
            }
            let mut rgba = bytes.to_vec();
            for p in rgba.chunks_exact_mut(4) {
                p.swap(0, 2);
                let a = u32::from(p[3]);
                for c in &mut p[..3] {
                    *c = if a == 0 { 0 } else { (u32::from(*c).min(a) * 255).div_ceil(a) as u8 };
                }
            }
            rgba
        }
        BitmapData::Mask(_) => return None,
    };
    has_color_ink(&data).then_some(())?;
    resample_color(Image { content: Content::Color, placement: p, data, ..Default::default() }, scale)
}

fn strike_order(strike_ppem: f32, ppem: f32) -> (bool, u16) {
    (strike_ppem < ppem, (strike_ppem - ppem).abs() as u16)
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() > MAX_ENCODED_BYTES || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    tile_pixels(width, height)?;
    Some((width, height))
}

fn decode_png(bytes: &[u8], pixels: usize) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: MAX_DECODER_BYTES });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().ok()?;
    let len = pixels * 4;
    if reader.output_buffer_size()? > len {
        return None;
    }
    let mut rgba = vec![0; len];
    let frame = reader.next_frame(&mut rgba).ok()?;
    let channels = frame.color_type.samples();
    if frame.buffer_size() != pixels * channels || frame.bit_depth != png::BitDepth::Eight {
        return None;
    }
    for i in (0..pixels).rev() {
        let src = &rgba[i * channels..][..channels];
        let pixel = match *src {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            [..] => break,
        };
        rgba[i * 4..][..4].copy_from_slice(&pixel);
    }
    Some(rgba)
}
