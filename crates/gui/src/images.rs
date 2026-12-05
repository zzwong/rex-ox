//! Images a program in a pane sent with the kitty graphics protocol: where
//! the terminal places them, in cells, and the textures they are drawn from.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
    time::Instant,
};

use ghostty_vt::{
    Terminal,
    kitty::graphics::{Graphics, ImageFormat, PlacementIteration, PlacementIterator, RustPngDecoder, set_png_decoder},
    render::{ImageIterator, ImageLayer, ImagePlacement, KittyPlacementKind, Snapshot},
};
use gpui_kit::{Bounds, Pixels, RenderImage, Window, point, size};

/// How many bytes of images a mirror keeps per screen: the default of
/// Ghostty and kitty, which programs that send images are tuned against.
pub const STORAGE_LIMIT: u64 = 320_000_000;

thread_local! {
    static PNG_DECODER: Cell<bool> = const { Cell::new(false) };
}

/// libghostty decodes PNG through a decoder kept per thread and called on
/// the thread that writes to the terminal. A `Terminal` stays on the thread
/// that made it, so installing the decoder where terminals are made puts it
/// where they are written.
pub fn install_png_decoder() {
    PNG_DECODER.with(|done| {
        if !done.get() {
            done.set(set_png_decoder(Some(Box::new(RustPngDecoder::new()))).is_ok());
        }
    });
}

/// Milliseconds on one clock that only moves forward, as kitty animations
/// are timed.
pub fn clock_ms(now: Instant) -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    now.saturating_duration_since(*EPOCH.get_or_init(Instant::now)).as_millis() as u64
}

/// Kitty's z-index bands, in the order they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    BelowBg,
    BelowText,
    AboveText,
}

impl Layer {
    fn of(z: i32) -> Self {
        if z < i32::MIN / 2 {
            Layer::BelowBg
        } else if z < 0 {
            Layer::BelowText
        } else {
            Layer::AboveText
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// One placement on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub image: u32,
    pub placement: u32,
    /// The image's generation, which changes whenever its pixels may have.
    pub generation: u64,
    pub layer: Layer,
    pub z: i32,
    /// Where it goes, in cells from the viewport's top left. Fractional
    /// where the program offset it by pixels or sized it in pixels; `y` is
    /// negative once its top has scrolled above the viewport.
    pub dest: Rect,
    /// The part of the image shown, in the image's pixels.
    pub src: Rect,
    /// The whole image, in pixels.
    pub size: (u32, u32),
}

pub struct Placements {
    direct: Option<PlacementIterator>,
    viewport: Option<ImageIterator>,
}

impl Placements {
    pub fn new() -> Self {
        Self { direct: PlacementIterator::new().ok(), viewport: ImageIterator::new().ok() }
    }

    /// Collect in drawing order. Scrolling and resizing can move placements
    /// without changing the image storage.
    pub fn collect(&mut self, t: &Terminal, snap: &Snapshot<'_>, out: &mut Vec<Placement>) {
        out.clear();
        let Ok(g) = t.kitty_graphics() else { return };
        if g.generation().unwrap_or(0) == 0 {
            return;
        }
        let cell = cell_px(t);
        // Keep direct placements on the storage path so they also work
        // before the mirror is told its size in pixels.
        if let Some(it) = &mut self.direct
            && let Ok(mut iter) = it.update(&g)
        {
            while let Some(p) = iter.next() {
                if let Some(found) = placement(t, &g, p, cell) {
                    out.push(found);
                }
            }
        }
        // Only the snapshot can position a virtual placement or its children.
        // Children of fixed placements can already be present in the direct list.
        if let Some(cell) = cell
            && let Some(it) = &mut self.viewport
            && let Ok(mut iter) = it.update(snap)
        {
            let direct_count = out.len();
            let mut direct_ids = None;
            while let Some(p) = iter.next() {
                let Ok(p) = p else { continue };
                if p.kind == KittyPlacementKind::Relative {
                    let ids = direct_ids.get_or_insert_with(|| {
                        out[..direct_count].iter().map(|p| (p.image, p.placement)).collect::<HashSet<_>>()
                    });
                    if ids.contains(&(p.image_id, p.placement_id)) {
                        continue;
                    }
                }
                if matches!(p.kind, KittyPlacementKind::Virtual | KittyPlacementKind::Relative)
                    && let Some(found) = snapshot_placement(&g, p, cell)
                {
                    out.push(found);
                }
            }
        }
        out.sort_by_key(|p| (p.layer, p.z, p.image, p.placement));
    }

    /// The snapshot sees the trailing row and gives all placements in the
    /// same coordinate space. Mixing in the direct iterator would draw some twice.
    /// On failure the caller must collect an aligned frame instead.
    pub fn collect_fractional(&mut self, t: &Terminal, snap: &Snapshot<'_>, out: &mut Vec<Placement>) -> bool {
        out.clear();
        let Ok(g) = t.kitty_graphics() else { return false };
        if g.generation().is_ok_and(|generation| generation == 0) {
            return true;
        }
        let Some(cell) = cell_px(t) else { return false };
        let Some(it) = self.viewport.as_mut() else { return false };
        let Ok(mut iter) = it.update(snap) else { return false };
        while let Some(p) = iter.next() {
            let Some(p) = p.ok().and_then(|p| snapshot_placement(&g, p, cell)) else {
                out.clear();
                return false;
            };
            out.push(p);
        }
        out.sort_by_key(|p| (p.layer, p.z, p.image, p.placement));
        true
    }
}

pub fn fractional_geometry_available(t: &Terminal) -> bool {
    cell_px(t).is_some() || t.kitty_graphics().is_ok_and(|g| g.generation().ok() == Some(0))
}

/// The size of a cell in the pixels the terminal places images in: those
/// of the server's emulator, which the stream's resize messages carry.
/// `None` when it was never told.
fn cell_px(t: &Terminal) -> Option<(f32, f32)> {
    let (cols, rows) = (t.cols().ok()?, t.rows().ok()?);
    let (w, h) = (t.width_px().ok()?, t.height_px().ok()?);
    (cols > 0 && rows > 0 && w > 0 && h > 0).then(|| (w as f32 / f32::from(cols), h as f32 / f32::from(rows)))
}

fn placement<'t>(
    t: &'t Terminal,
    g: &Graphics<'t>,
    p: &PlacementIteration<'t>,
    cell: Option<(f32, f32)>,
) -> Option<Placement> {
    if p.is_virtual().unwrap_or(true) {
        return None;
    }
    let id = p.image_id().ok()?;
    let img = g.image(id)?;
    let pos = p.viewport_pos(&img, t).ok()??;
    let src = p.source_rect(&img).ok()?;
    let (iw, ih) = (img.width().ok()?, img.height().ok()?);
    if src.width == 0 || src.height == 0 || iw == 0 || ih == 0 {
        return None;
    }
    let (col, row) = (pos.col as f32, pos.row as f32);
    let dest = match cell {
        Some((cw, ch)) => {
            let px = p.pixel_size(&img, t).ok()?;
            Rect {
                x: col + p.x_offset().unwrap_or(0) as f32 / cw,
                y: row + p.y_offset().unwrap_or(0) as f32 / ch,
                w: px.width as f32 / cw,
                h: px.height as f32 / ch,
            }
        }
        // Without a cell size there are no pixels to place by, but the
        // cells the terminal gives the image still hold.
        None => {
            let grid = p.grid_size(&img, t).ok()?;
            Rect { x: col, y: row, w: grid.cols as f32, h: grid.rows as f32 }
        }
    };
    if dest.w <= 0.0 || dest.h <= 0.0 {
        return None;
    }
    let z = p.z().unwrap_or(0);
    Some(Placement {
        image: id,
        placement: p.placement_id().unwrap_or(0),
        generation: img.generation().ok()?,
        layer: Layer::of(z),
        z,
        dest,
        src: Rect { x: src.x as f32, y: src.y as f32, w: src.width as f32, h: src.height as f32 },
        size: (iw, ih),
    })
}

fn snapshot_placement(g: &Graphics<'_>, p: ImagePlacement, (cw, ch): (f32, f32)) -> Option<Placement> {
    if p.source_width == 0 || p.source_height == 0 || p.pixel_width == 0 || p.pixel_height == 0 {
        return None;
    }
    let img = g.image(p.image_id)?;
    Some(Placement {
        image: p.image_id,
        placement: p.placement_id,
        generation: p.image_generation,
        layer: match p.layer {
            ImageLayer::BelowBackground => Layer::BelowBg,
            ImageLayer::BelowText => Layer::BelowText,
            ImageLayer::AboveText => Layer::AboveText,
        },
        z: p.z,
        dest: Rect {
            x: p.viewport_col as f32 + p.cell_offset_x as f32 / cw,
            y: p.viewport_row as f32 + p.cell_offset_y as f32 / ch,
            w: p.pixel_width as f32 / cw,
            h: p.pixel_height as f32 / ch,
        },
        src: Rect { x: p.source_x as f32, y: p.source_y as f32, w: p.source_width as f32, h: p.source_height as f32 },
        size: (img.width().ok()?, img.height().ok()?),
    })
}

/// Where the whole image goes so its source rectangle lands on `dest`.
/// Painting it there clipped to `dest` shows just that rectangle.
///
/// The texture carries `BORDER` texels of padding, which are part of the
/// whole image but never part of what is shown.
pub fn image_bounds(dest: Bounds<Pixels>, p: &Placement) -> Bounds<Pixels> {
    let (sx, sy) = (dest.size.width / p.src.w, dest.size.height / p.src.h);
    let border = BORDER as f32;
    Bounds {
        origin: dest.origin - point(sx * (p.src.x + border), sy * (p.src.y + border)),
        size: size(sx * (p.size.0 as f32 + 2.0 * border), sy * (p.size.1 as f32 + 2.0 * border)),
    }
}

/// A pane's images as GPUI textures, keyed by image id. Only images with a
/// placement on screen are kept, so a program that keeps replacing its
/// images holds one texture for each it shows.
#[derive(Default)]
pub struct Textures {
    map: HashMap<u32, Texture>,
}

struct Texture {
    generation: u64,
    image: Arc<RenderImage>,
}

impl Textures {
    pub fn get(&self, id: u32) -> Option<&Arc<RenderImage>> {
        self.map.get(&id).map(|t| &t.image)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Makes the textures match `shown`, the placements of `t` on screen,
    /// handing each one that is replaced or no longer shown to `release`.
    /// GPUI keeps an image's texture until it is dropped from the window's
    /// atlas, so `release` must do that.
    pub fn sync(&mut self, t: &Terminal, shown: &[Placement], mut release: impl FnMut(Arc<RenderImage>)) {
        self.map.retain(|id, tex| {
            let keep = shown.iter().any(|p| p.image == *id && p.generation == tex.generation);
            if !keep {
                release(tex.image.clone());
            }
            keep
        });
        if shown.iter().all(|p| self.map.contains_key(&p.image)) {
            return;
        }
        let Ok(g) = t.kitty_graphics() else { return };
        for p in shown {
            if self.map.contains_key(&p.image) {
                continue;
            }
            let Some(img) = g.image(p.image) else { continue };
            if img.generation().ok() != Some(p.generation) {
                continue;
            }
            if let Some(image) = texture(&img) {
                self.map.insert(p.image, Texture { generation: p.generation, image });
            }
        }
    }

    /// Hands every texture to `release`, for a pane that is no longer drawn.
    pub fn clear(&mut self, mut release: impl FnMut(Arc<RenderImage>)) {
        for (_, tex) in self.map.drain() {
            release(tex.image);
        }
    }
}

pub(crate) fn release_window_textures(textures: HashMap<String, Textures>, window: &mut Window) {
    for mut pane in textures.into_values() {
        pane.clear(|image| {
            let _ = window.drop_image(image);
        });
    }
}

/// Texels of replicated edge pixels around each texture. GPUI draws an
/// image from a tile in a shared atlas and samples it linearly, so a scaled
/// image's outermost pixels would otherwise mix with the tile packed beside
/// it, which changes whenever another image is added or removed. Replicated
/// border texels put the image's own edge pixels under that filter instead.
const BORDER: u32 = 1;

/// The image's pixels as GPUI takes them: BGRA, alpha not premultiplied.
fn texture(img: &ghostty_vt::kitty::graphics::Image<'_>) -> Option<Arc<RenderImage>> {
    let (w, h) = (img.width().ok()?, img.height().ok()?);
    // The border copies edge pixels, so an image needs at least one.
    if w == 0 || h == 0 {
        return None;
    }
    let bgra = to_bgra(img.format().ok()?, w, h, img.data().ok()?)?;
    let buf = image::RgbaImage::from_raw(w, h, bgra)?;
    let buf = bordered(&buf);
    Some(Arc::new(RenderImage::new([image::Frame::new(buf)])))
}

fn bordered(src: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = src.dimensions();
    let (bw, bh) = (w + 2 * BORDER, h + 2 * BORDER);
    let source = src.as_raw();
    let mut out = Vec::with_capacity((bw * bh * 4) as usize);
    for y in 0..bh {
        let sy = y.saturating_sub(BORDER).min(h - 1);
        for x in 0..bw {
            let sx = x.saturating_sub(BORDER).min(w - 1);
            let at = ((sy * w + sx) * 4) as usize;
            out.extend_from_slice(&source[at..at + 4]);
        }
    }
    image::RgbaImage::from_raw(bw, bh, out).expect("a bordered copy holds every pixel")
}

fn to_bgra(format: ImageFormat, w: u32, h: u32, data: &[u8]) -> Option<Vec<u8>> {
    let pixels = w as usize * h as usize;
    let per = match format {
        ImageFormat::Rgba => 4,
        ImageFormat::Rgb => 3,
        ImageFormat::GrayAlpha => 2,
        ImageFormat::Gray => 1,
        // libghostty stores PNG decoded, as RGBA.
        _ => return None,
    };
    if data.len() != pixels * per {
        return None;
    }
    let mut out = Vec::with_capacity(pixels * 4);
    for px in data.chunks_exact(per) {
        let bgra = match *px {
            [r, g, b, a] => [b, g, r, a],
            [r, g, b] => [b, g, r, 0xff],
            [v, a] => [v, v, v, a],
            [v] => [v, v, v, 0xff],
            _ => unreachable!("chunks of 1 to 4 bytes"),
        };
        out.extend_from_slice(&bgra);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use ghostty_vt::{render::RenderState, terminal::Options};
    use gpui_kit::{Size, px};

    use super::*;

    const RED: [u8; 4] = [0xe0, 0x20, 0x20, 0xff];
    const GREEN: [u8; 4] = [0x20, 0xc0, 0x20, 0xff];
    const BLUE: [u8; 4] = [0x20, 0x40, 0xe0, 0xff];
    const YELLOW: [u8; 4] = [0xf0, 0xd0, 0x10, 0xff];

    /// A `px`-square RGBA image in four quadrants: red, green, blue, yellow.
    fn quadrants(px: usize) -> Vec<u8> {
        let half = px / 2;
        let mut out = Vec::new();
        for y in 0..px {
            for x in 0..px {
                out.extend_from_slice(match (x < half, y < half) {
                    (true, true) => &RED,
                    (false, true) => &GREEN,
                    (true, false) => &BLUE,
                    (false, false) => &YELLOW,
                });
            }
        }
        out
    }

    fn apc(keys: &str, payload: &[u8]) -> Vec<u8> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(payload);
        format!("\x1b_G{keys};{b64}\x1b\\").into_bytes()
    }

    /// A terminal of 20x10 cells, each 10x20 pixels, as the server's
    /// resize messages leave a mirror.
    fn terminal() -> Terminal {
        let mut t = Terminal::new(Options { cols: 20, rows: 10, max_scrollback: 1 << 20 }).unwrap();
        t.resize(20, 10, 10, 20).unwrap();
        t.set_kitty_image_storage_limit(STORAGE_LIMIT).unwrap();
        t
    }

    fn shown(t: &Terminal) -> (u64, Vec<Placement>) {
        let mut render = RenderState::new().unwrap();
        let snap = render.update(t).unwrap();
        let mut out = Vec::new();
        Placements::new().collect(t, &snap, &mut out);
        (t.kitty_graphics().unwrap().generation().unwrap(), out)
    }

    fn pixels(t: &Terminal, id: u32) -> (u32, u32, ImageFormat, Vec<u8>) {
        let g = t.kitty_graphics().unwrap();
        let img = g.image(id).unwrap();
        (img.width().unwrap(), img.height().unwrap(), img.format().unwrap(), img.data().unwrap().to_vec())
    }

    #[test]
    fn the_linked_libghostty_has_kitty_graphics() {
        assert!(ghostty_vt::build_info::supports_kitty_graphics().unwrap());
    }

    #[test]
    fn a_direct_rgba_image_is_placed_at_the_cursor() {
        let mut t = terminal();
        t.vt_write(b"\x1b[3;5H");
        t.vt_write(&apc("f=32,s=8,v=8,a=T,i=1,q=2", &quadrants(8)));
        let (generation, shown) = shown(&t);
        assert_ne!(generation, 0);
        assert_eq!(shown.len(), 1);
        let p = &shown[0];
        assert_eq!((p.image, p.layer, p.size), (1, Layer::AboveText, (8, 8)));
        // 8 pixels are 0.8 of a 10-pixel cell wide and 0.4 of a 20-pixel one high.
        assert_eq!(p.dest, Rect { x: 4.0, y: 2.0, w: 0.8, h: 0.4 });
        assert_eq!(p.src, Rect { x: 0.0, y: 0.0, w: 8.0, h: 8.0 });
        assert_eq!(pixels(&t, 1), (8, 8, ImageFormat::Rgba, quadrants(8)));
    }

    #[test]
    fn rgb_and_gray_become_opaque_bgra() {
        let rgb: Vec<u8> = quadrants(2).chunks(4).flat_map(|p| p[..3].to_vec()).collect();
        let mut t = terminal();
        t.vt_write(&apc("f=24,s=2,v=2,a=T,i=2,q=2", &rgb));
        let (w, h, format, data) = pixels(&t, 2);
        assert_eq!((w, h, format), (2, 2, ImageFormat::Rgb));
        let bgra = to_bgra(format, w, h, &data).unwrap();
        assert_eq!(&bgra[..4], &[RED[2], RED[1], RED[0], 0xff]);
        assert_eq!(&bgra[12..], &[YELLOW[2], YELLOW[1], YELLOW[0], 0xff]);
        assert_eq!(to_bgra(ImageFormat::Gray, 1, 1, &[7]), Some(vec![7, 7, 7, 0xff]));
        assert_eq!(to_bgra(ImageFormat::GrayAlpha, 1, 1, &[7, 9]), Some(vec![7, 7, 7, 9]));
        // A short buffer is not an image.
        assert_eq!(to_bgra(ImageFormat::Rgba, 2, 2, &[0; 15]), None);
    }

    #[test]
    fn a_png_decodes_to_rgba_once_the_decoder_is_installed() {
        let png = {
            let mut out = Vec::new();
            let mut enc = png::Encoder::new(&mut out, 4, 4);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&quadrants(4)).unwrap();
            out
        };
        install_png_decoder();
        let mut t = terminal();
        t.vt_write(&apc("f=100,a=T,i=3,q=2", &png));
        assert_eq!(pixels(&t, 3), (4, 4, ImageFormat::Rgba, quadrants(4)));
        assert_eq!(shown(&t).1.len(), 1);
    }

    #[test]
    fn a_chunked_transmission_lands_when_the_last_chunk_does() {
        let data = quadrants(16);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
        let parts: Vec<&str> = b64.as_bytes().chunks(512).map(|c| std::str::from_utf8(c).unwrap()).collect();
        let mut t = terminal();
        t.vt_write(format!("\x1b_Gf=32,s=16,v=16,a=T,i=4,q=2,m=1;{}\x1b\\", parts[0]).as_bytes());
        for p in &parts[1..parts.len() - 1] {
            t.vt_write(format!("\x1b_Gm=1;{p}\x1b\\").as_bytes());
        }
        assert!(shown(&t).1.is_empty(), "placed before the last chunk");
        t.vt_write(format!("\x1b_Gm=0;{}\x1b\\", parts[parts.len() - 1]).as_bytes());
        assert_eq!(pixels(&t, 4).3, data);
        assert_eq!(shown(&t).1.len(), 1);
    }

    #[test]
    fn a_playing_animation_moves_a_frame_per_tick_as_a_new_generation() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,q=2", &[RED; 4].concat()));
        t.vt_write(&apc("a=f,f=32,s=2,v=2,i=1,q=2,z=100", &[BLUE; 4].concat()));
        t.vt_write(b"\x1b_Ga=a,i=1,r=1,z=100,q=2\x1b\\\x1b_Ga=a,i=1,s=3,q=2\x1b\\");
        assert_eq!(t.tick_kitty_animations(1000).unwrap(), Some(1100));
        let first = shown(&t).1[0].generation;
        assert_eq!(&pixels(&t, 1).3[..4], &RED);
        assert_eq!(t.tick_kitty_animations(1100).unwrap(), Some(1200));
        assert_ne!(shown(&t).1[0].generation, first);
        assert_eq!(&pixels(&t, 1).3[..4], &BLUE);
    }

    #[test]
    fn a_compressed_image_is_stored_inflated() {
        // zlib with one stored deflate block, which needs no compressor.
        let data = quadrants(4);
        let mut z = vec![0x78, 0x01, 0x01];
        let n = data.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(&data);
        let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &x| {
            let a = (a + u32::from(x)) % 65521;
            (a, (b + a) % 65521)
        });
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=4,v=4,o=z,a=T,i=1,q=2", &z));
        assert_eq!(pixels(&t, 1).3, data);
    }

    #[test]
    fn cells_offsets_and_a_source_rectangle_set_the_geometry() {
        let mut t = terminal();
        // The bottom-right quadrant of a 16-pixel image, in 4x2 cells,
        // offset 5 pixels right and 10 down within the first cell. The
        // offset comes off the size, so the image ends where the cells do.
        t.vt_write(b"\x1b[2;3H");
        t.vt_write(&apc("f=32,s=16,v=16,a=T,i=5,q=2,x=8,y=8,w=8,h=8,c=4,r=2,X=5,Y=10", &quadrants(16)));
        let p = &shown(&t).1[0];
        assert_eq!(p.src, Rect { x: 8.0, y: 8.0, w: 8.0, h: 8.0 });
        assert_eq!(p.dest, Rect { x: 2.5, y: 1.5, w: 3.5, h: 1.5 });

        // Cells of 9x18 pixels drawn here: the whole image, border included,
        // is placed so the crop's corner lands on the destination's.
        let dest = Bounds { origin: point(px(100.0), px(50.0)), size: size(px(36.0), px(36.0)) };
        let whole = image_bounds(dest, p);
        assert_eq!(whole.origin, point(px(59.5), px(9.5)));
        assert_eq!(whole.size, size(px(81.0), px(81.0)));
    }

    #[test]
    fn a_mirror_without_a_cell_size_still_covers_the_given_cells() {
        let mut t = Terminal::new(Options { cols: 20, rows: 10, max_scrollback: 0 }).unwrap();
        t.vt_write(&apc("f=32,s=8,v=8,a=T,i=6,q=2,c=3,r=2", &quadrants(8)));
        let p = &shown(&t).1[0];
        assert_eq!(p.dest, Rect { x: 0.0, y: 0.0, w: 3.0, h: 2.0 });
    }

    #[test]
    fn layers_follow_z_and_order_the_placements() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=9,q=2,z=5", &quadrants(2)));
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=8,q=2,z=-1", &quadrants(2)));
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=7,q=2,z=-1073741825", &quadrants(2)));
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=6,q=2,z=0", &quadrants(2)));
        let order: Vec<(u32, Layer)> = shown(&t).1.iter().map(|p| (p.image, p.layer)).collect();
        assert_eq!(
            order,
            vec![(7, Layer::BelowBg), (8, Layer::BelowText), (6, Layer::AboveText), (9, Layer::AboveText)]
        );
    }

    #[test]
    fn placeholder_runs_decode_ids_and_inherit_missing_diacritics() {
        let mut t = terminal();
        let id = 42 | (2 << 24);
        t.vt_write(&apc(&format!("f=32,s=8,v=8,a=T,i={id},p=4,U=1,c=1,r=1,q=2"), &quadrants(8)));
        t.vt_write(format!("\x1b_Ga=p,i={id},p=9,U=1,c=4,r=2,q=2\x1b\\").as_bytes());
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=6,q=2", &quadrants(2)));
        // Row 1, columns 0-3. The final three cells omit, respectively,
        // all diacritics, column and high byte, or just the high byte.
        t.vt_write(
            "\x1b[2;3H\x1b[38;5;42;58;2;0;0;9m\u{10eeee}\u{30d}\u{305}\u{30e}\
             \u{10eeee}\u{10eeee}\u{30d}\u{10eeee}\u{30d}\u{310}"
                .as_bytes(),
        );
        let (_, on) = shown(&t);
        assert_eq!(on.len(), 2);
        let p = &on[0];
        assert_eq!((p.image, p.placement, p.layer, p.z), (id, 9, Layer::BelowText, -1));
        assert_eq!(p.dest, Rect { x: 2.0, y: 1.0, w: 4.0, h: 1.0 });
        assert_eq!(p.src, Rect { x: 0.0, y: 4.0, w: 8.0, h: 4.0 });
        assert_eq!((on[1].image, on[1].layer), (6, Layer::AboveText));
    }

    #[test]
    fn placeholder_inheritance_requires_adjacent_cells_with_matching_ids_and_coordinates() {
        let mut t = terminal();
        let low = 0x01022a;
        let other = 0x01022b;
        let high = low | (2 << 24);
        for id in [low, high, other] {
            t.vt_write(&apc(&format!("f=32,s=8,v=8,a=T,i={id},p=7,U=1,c=4,r=2,q=2"), &quadrants(8)));
        }
        t.vt_write(format!("\x1b_Ga=p,i={low},p=8,U=1,c=4,r=2,q=2\x1b\\").as_bytes());
        let first = "\x1b[38;2;1;2;42;58;5;7m\u{10eeee}\u{305}\u{305}\u{30e}";
        let cases = [
            ("\u{10eeee}\u{30d}", (low, 7, 1.0, 0.0, 4.0)),
            ("\u{10eeee}\u{305}\u{30e}", (low, 7, 1.0, 4.0, 0.0)),
            ("\x1b[58;5;8m\u{10eeee}\u{305}\u{30d}", (low, 8, 1.0, 2.0, 0.0)),
            (" \u{10eeee}", (low, 7, 2.0, 0.0, 0.0)),
            ("\x1b[38;2;1;2;43m\u{10eeee}", (other, 7, 1.0, 0.0, 0.0)),
        ];
        for (y, (next, _)) in cases.iter().enumerate() {
            t.vt_write(format!("\x1b[{};1H{first}{next}", y + 1).as_bytes());
        }
        // Wrapping advances to a different row, not a continuation of the run.
        t.vt_write(format!("\x1b[6;20H{first}\u{10eeee}").as_bytes());
        let (_, on) = shown(&t);
        for (y, (_, expected)) in cases.into_iter().enumerate() {
            let row: Vec<_> = on.iter().filter(|p| p.dest.y == y as f32).collect();
            assert_eq!(row.len(), 2);
            let p = row[0];
            assert_eq!((p.image, p.placement, p.dest.x, p.src.x, p.src.y), expected);
            assert_eq!((row[1].image, row[1].dest.x, row[1].dest.w), (high, 0.0, 1.0));
        }
        let p = on.iter().find(|p| p.dest.y == 6.0).unwrap();
        assert_eq!((p.image, p.dest.x, p.src.x, p.src.y), (low, 0.0, 0.0, 0.0));
    }

    #[test]
    fn a_partial_placeholder_row_is_recomputed_after_resizing_cells() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=8,v=8,a=T,i=42,U=1,c=4,r=2,q=2", &quadrants(8)));
        t.vt_write("\x1b[3;5H\x1b[38;2;0;0;42m\u{10eeee}\u{30d}\u{30e}\u{10eeee}".as_bytes());
        let mut render = RenderState::new().unwrap();
        let mut placements = Placements::new();
        let mut on = Vec::new();
        placements.collect(&t, &render.update(&t).unwrap(), &mut on);
        assert_eq!(on.len(), 1);
        let src = Rect { x: 4.0, y: 4.0, w: 4.0, h: 4.0 };
        assert_eq!(on[0].src, src);
        assert_eq!(on[0].dest, Rect { x: 4.0, y: 2.0, w: 2.0, h: 1.0 });

        // The square image occupies the middle two columns of the grid
        // once the server's cells are square rather than tall.
        t.resize(20, 10, 20, 20).unwrap();
        placements.collect(&t, &render.update(&t).unwrap(), &mut on);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].src, src);
        assert_eq!(on[0].dest, Rect { x: 4.0, y: 2.0, w: 1.0, h: 1.0 });
    }

    #[test]
    fn replacing_an_image_changes_its_generation_and_delete_removes_it() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,q=2", &quadrants(2)));
        let (g1, first) = shown(&t);
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,q=2", &quadrants(2)));
        let (g2, second) = shown(&t);
        assert!(g2 > g1);
        assert_eq!(second.len(), 1);
        assert_ne!(first[0].generation, second[0].generation);
        t.vt_write(b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\");
        assert!(shown(&t).1.is_empty());
        assert!(t.kitty_graphics().unwrap().image(1).is_none());
    }

    #[test]
    fn a_placement_relative_to_a_fixed_parent_is_drawn_once_in_both_views() {
        let mut t = terminal();
        t.vt_write(b"\x1b[3;5H");
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,p=17,c=2,r=2,C=1,q=2", &quadrants(2)));
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=2,p=18,P=1,Q=17,H=1,V=1,c=1,r=1,C=1,q=2", &quadrants(2)));
        let mut render = RenderState::new().unwrap();
        let mut placements = Placements::new();
        let snap = render.update(&t).unwrap();
        let mut aligned = Vec::new();
        placements.collect(&t, &snap, &mut aligned);
        let mut precise = Vec::new();
        assert!(placements.collect_fractional(&t, &snap, &mut precise));
        assert_eq!(precise.iter().map(|p| (p.image, p.placement)).collect::<Vec<_>>(), [(1, 17), (2, 18)]);
        assert_eq!(aligned, precise);
    }

    #[test]
    fn fractional_snapshot_keeps_crossing_images_once_and_includes_edge_placements() {
        use ghostty_vt::{render::Overscan, terminal::ScrollViewport};

        let mut t = terminal();
        t.vt_write(b"\x1b[10;1H\n\x1b[9;3H");
        t.vt_write(&apc("f=32,s=4,v=4,a=T,i=1,c=2,r=2,z=-1,C=1,q=2", &quadrants(4)));
        t.vt_write(b"\x1b[10;7H");
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=2,c=1,r=1,C=1,q=2", &quadrants(2)));
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=42,U=1,c=1,r=1,q=2", &quadrants(2)));
        t.vt_write("\x1b[10;10H\x1b[38;5;42m\u{10eeee}\x1b[0m".as_bytes());
        t.scroll_viewport(ScrollViewport::Delta(-1));

        let (_, aligned) = shown(&t);
        assert_eq!(aligned.len(), 1);
        assert_eq!(aligned[0].dest, Rect { x: 2.0, y: 9.0, w: 2.0, h: 2.0 });
        let mut render = RenderState::new().unwrap();
        render.set_overscan(Overscan { above: 0, below: 1 }).unwrap();
        let mut out = Vec::new();
        assert!(Placements::new().collect_fractional(&t, &render.update(&t).unwrap(), &mut out));
        assert_eq!(out.iter().map(|p| p.image).collect::<Vec<_>>(), [1, 42, 2]);
        assert_eq!(out[0], aligned[0]);
        // The square placeholder image is centered in a 10-by-20 cell.
        assert_eq!((out[1].dest.y, out[2].dest.y), (10.25, 10.0));

        render.set_overscan(Overscan::default()).unwrap();
        Placements::new().collect(&t, &render.update(&t).unwrap(), &mut out);
        assert_eq!(out, aligned);
    }

    #[test]
    fn an_image_follows_the_text_into_the_scrollback_and_off_screen() {
        let mut t = terminal();
        t.vt_write(b"\x1b[5;1H");
        t.vt_write(&apc("f=32,s=4,v=4,a=T,i=1,q=2,c=2,r=2", &quadrants(4)));
        t.vt_write(b"\x1b[10;1H\n\n\n");
        assert_eq!(shown(&t).1[0].dest.y, 1.0);
        t.vt_write(b"\n\n");
        // Its top row has scrolled off; the bottom one still shows.
        assert_eq!(shown(&t).1[0].dest.y, -1.0);
        t.vt_write(b"\n");
        assert!(shown(&t).1.is_empty());
        // Scrolled back, the view shows it again.
        t.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Delta(-3));
        assert_eq!(shown(&t).1[0].dest.y, 1.0);
    }

    #[test]
    fn the_alternate_screen_has_its_own_images() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,q=2", &quadrants(2)));
        t.vt_write(b"\x1b[?1049h");
        assert!(shown(&t).1.is_empty());
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=2,q=2", &quadrants(2)));
        assert_eq!(shown(&t).1[0].image, 2);
        t.vt_write(b"\x1b[?1049l");
        assert_eq!(shown(&t).1[0].image, 1);
    }

    #[test]
    fn textures_are_rebuilt_on_replacement_and_released_when_gone() {
        let mut t = terminal();
        let mut tex = Textures::default();
        let mut released = Vec::new();
        for _ in 0..300 {
            t.vt_write(&apc("f=32,s=8,v=8,a=T,i=1,q=2", &quadrants(8)));
            let (_, on) = shown(&t);
            tex.sync(&t, &on, |i| released.push(i.id));
            assert_eq!(tex.len(), 1);
        }
        assert_eq!(released.len(), 299);
        let kept = tex.get(1).unwrap().id;
        // Nothing changed: nothing is rebuilt.
        let (_, on) = shown(&t);
        tex.sync(&t, &on, |i| released.push(i.id));
        assert_eq!(tex.get(1).unwrap().id, kept);
        t.vt_write(b"\x1b_Ga=d,d=A,q=2\x1b\\");
        let (_, on) = shown(&t);
        tex.sync(&t, &on, |i| released.push(i.id));
        assert_eq!(tex.len(), 0);
        assert_eq!(released.last(), Some(&kept));
        let bytes = tex.get(1).map(|i| i.as_bytes(0).unwrap().len());
        assert_eq!(bytes, None);
    }

    #[test]
    fn replacement_stream_does_not_reuse_textures_with_the_same_ids() {
        let mut first = terminal();
        let mut second = terminal();
        let cmd = "f=32,s=2,v=2,a=T,i=1,q=2";
        first.vt_write(&apc(cmd, &quadrants(2)));
        let different = quadrants(2).into_iter().map(|byte| !byte).collect::<Vec<_>>();
        second.vt_write(&apc(cmd, &different));
        let (_, initial) = shown(&first);
        let (_, replacement) = shown(&second);
        assert_eq!(initial[0].image, replacement[0].image);
        assert_ne!(initial[0].generation, replacement[0].generation);
        let mut tex = Textures::default();
        tex.sync(&first, &initial, |_| {});
        let old = tex.get(1).unwrap().clone();
        let mut released = Vec::new();
        tex.sync(&second, &replacement, |image| released.push(image.id));
        assert_eq!(released, [old.id]);
        assert_ne!(old.as_bytes(0), tex.get(1).unwrap().as_bytes(0));
    }

    #[test]
    fn a_texture_replicates_its_edge_pixels_once_on_every_side() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=4,v=4,a=T,i=1,q=2", &quadrants(4)));
        let (_, on) = shown(&t);
        let mut tex = Textures::default();
        tex.sync(&t, &on, |_| {});
        let image = tex.get(1).unwrap();
        let Size { width, height } = image.size(0);
        let (w, h) = (width.0, height.0);
        let border = BORDER as i32;
        assert_eq!((w, h), (4 + 2 * border, 4 + 2 * border));
        let bytes = image.as_bytes(0).unwrap();
        let texture_pixel = |x: i32, y: i32| {
            let at = ((y * w + x) * 4) as usize;
            let [b, g, r, a] = bytes[at..at + 4].try_into().unwrap();
            [r, g, b, a]
        };
        let source = quadrants(4);
        let source_pixel = |x: i32, y: i32| {
            let at = ((y * 4 + x) * 4) as usize;
            let [r, g, b, a] = source[at..at + 4].try_into().unwrap();
            [r, g, b, a]
        };
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = ((x - border).clamp(0, 3), (y - border).clamp(0, 3));
                assert_eq!(texture_pixel(x, y), source_pixel(sx, sy), "texel {x},{y}");
            }
        }

        // The border texels are outside the source, so only the original
        // pixels land on the placement.
        let dest = Bounds { origin: point(px(100.0), px(40.0)), size: size(px(60.0), px(30.0)) };
        let p = &on[0];
        assert_eq!((p.src.x, p.src.y, p.src.w, p.src.h), (0.0, 0.0, 4.0, 4.0));
        let whole = image_bounds(dest, p);
        let (sx, sy) = (dest.size.width / p.src.w, dest.size.height / p.src.h);
        assert_eq!(whole.origin, point(dest.origin.x - sx * BORDER as f32, dest.origin.y - sy * BORDER as f32));
        assert_eq!(whole.size, size(sx * w as f32, sy * h as f32));
        assert_eq!(whole.origin.x + sx * BORDER as f32, dest.origin.x);
        assert_eq!(whole.origin.y + sy * BORDER as f32, dest.origin.y);
    }

    #[test]
    fn both_views_place_a_direct_image_the_same_on_an_aligned_terminal() {
        let mut t = terminal();
        t.vt_write(b"\x1b[3;5H");
        t.vt_write(&apc("f=32,s=8,v=8,a=T,i=1,q=2", &quadrants(8)));
        let mut render = RenderState::new().unwrap();
        let mut placements = Placements::new();
        let snap = render.update(&t).unwrap();
        let mut aligned = Vec::new();
        placements.collect(&t, &snap, &mut aligned);
        let mut precise = Vec::new();
        assert!(placements.collect_fractional(&t, &snap, &mut precise));
        let geometry = |p: &Placement| (p.dest, p.src, p.size);
        assert_eq!(aligned.len(), 1);
        assert_eq!(aligned.iter().map(geometry).collect::<Vec<_>>(), precise.iter().map(geometry).collect::<Vec<_>>());
    }

    #[test]
    fn a_texture_holds_bgra() {
        let mut t = terminal();
        t.vt_write(&apc("f=32,s=2,v=2,a=T,i=1,q=2", &quadrants(2)));
        let (_, on) = shown(&t);
        let mut tex = Textures::default();
        tex.sync(&t, &on, |_| {});
        let bytes = tex.get(1).unwrap().as_bytes(0).unwrap();
        assert_eq!(&bytes[..4], &[RED[2], RED[1], RED[0], RED[3]]);
    }
}
