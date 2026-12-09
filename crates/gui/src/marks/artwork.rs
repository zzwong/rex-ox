//! One viewport-fitted image per device bucket, shared by all app windows.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{StreamExt, channel::mpsc};
use gpui_kit::{App, Bounds, Global, Pixels, RenderImage, Task, Window, swap_rgba_pa_to_bgra};
use resvg::tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, Rect, Transform};
use rex_core::program::Program;

use super::spec;

const BUCKETS: [u32; 9] = [12, 15, 18, 24, 30, 36, 48, 72, 96];

type Key = (Program, u32);

fn bucket(device_side: u32) -> u32 {
    BUCKETS.into_iter().find(|&b| b >= device_side).unwrap_or(BUCKETS[BUCKETS.len() - 1])
}

fn key_for_bounds(p: Program, bounds: Bounds<Pixels>, window: &Window) -> Key {
    // Match paint_image, which snaps the edges, not the origin and size separately.
    let width = window.pixel_snap(bounds.right()) - window.pixel_snap(bounds.left());
    let height = window.pixel_snap(bounds.bottom()) - window.pixel_snap(bounds.top());
    let side = (f32::from(width.max(height)) * window.scale_factor()).round() as u32;
    (p, bucket(side))
}

struct Request {
    key: Key,
    bytes: &'static [u8],
}

enum Frame {
    Pending,
    Ready { image: Arc<RenderImage>, atlas_error: bool },
    Failed,
}

struct Artwork {
    frames: HashMap<Key, Frame>,
    requests: mpsc::UnboundedSender<Request>,
    _receiver: Task<()>,
    #[cfg(feature = "terminal-bench")]
    trace: bool,
}

impl Global for Artwork {}

impl Artwork {
    fn start(cx: &App) -> Self {
        // The fixed catalog and bucket set bound both queues. The UI inserts a
        // pending slot before sending, so windows never queue duplicate work.
        let (requests, mut queue) = mpsc::unbounded::<Request>();
        let (completed, mut results) = mpsc::unbounded();
        #[cfg(feature = "terminal-bench")]
        let trace = std::env::var_os("REX_OX_ARTWORK_TRACE").is_some();
        cx.background_executor()
            .spawn(async move {
                let mut trees = HashMap::new();
                while let Some(Request { key: (p, b), bytes }) = queue.next().await {
                    #[cfg(feature = "terminal-bench")]
                    let (start, cold) = (std::time::Instant::now(), !trees.contains_key(&p));
                    // Only Lua's reviewed carrier may embed a raster image.
                    let tree = trees.entry(p).or_insert_with(|| parse(bytes, p == Program::Lua));
                    #[cfg(feature = "terminal-bench")]
                    let parsed = start.elapsed();
                    let pixels = tree.as_ref().and_then(|tree| raster(tree, b));
                    #[cfg(feature = "terminal-bench")]
                    if trace {
                        eprintln!(
                            "artwork {}: source={}B bucket={b} cold_parse={cold} parse={parsed:?} raster={:?} frame={}B",
                            p.key(), bytes.len(), start.elapsed().saturating_sub(parsed),
                            pixels.as_ref().map_or(0, |pix| pix.len()),
                        );
                    }
                    if completed.unbounded_send(((p, b), pixels)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        let receiver = cx.spawn(async move |cx| {
            while let Some((key, pixels)) = results.next().await {
                cx.update(|cx| Self::finish(key, pixels, cx));
            }
        });
        Self {
            frames: HashMap::new(),
            requests,
            _receiver: receiver,
            #[cfg(feature = "terminal-bench")]
            trace,
        }
    }

    fn finish(key: Key, pixels: Option<Vec<u8>>, cx: &mut App) {
        let (p, b) = key;
        let frame = pixels.and_then(|bytes| image::RgbaImage::from_raw(b, b, bytes)).map_or_else(
            || {
                let path = spec(p).colour.as_ref().expect("requested artwork").path;
                eprintln!("rex-gui: could not rasterize bundled artwork {path} at {b} px");
                Frame::Failed
            },
            |buf| Frame::Ready { image: Arc::new(RenderImage::new([image::Frame::new(buf)])), atlas_error: false },
        );
        cx.global_mut::<Self>().frames.insert(key, frame);
        cx.refresh_windows();
    }

    fn frame(key: Key, cx: &mut App) -> Option<Arc<RenderImage>> {
        let bytes = spec(key.0).colour.as_ref()?.bytes;
        if !cx.has_global::<Self>() {
            let cache = Self::start(cx);
            cx.set_global(cache);
        }
        let cache = cx.global::<Self>();
        match cache.frames.get(&key) {
            Some(Frame::Ready { image, .. }) => Some(image.clone()),
            Some(_) => None,
            None => {
                let cache = cx.global_mut::<Self>();
                cache.frames.insert(key, Frame::Pending);
                if cache.requests.unbounded_send(Request { key, bytes }).is_err() {
                    cache.frames.insert(key, Frame::Failed);
                }
                #[cfg(feature = "terminal-bench")]
                if cache.trace {
                    let pending = cache.frames.values().filter(|frame| matches!(frame, Frame::Pending)).count();
                    eprintln!("artwork {}: queued bucket={} pending={pending}", key.0.key(), key.1);
                }
                None
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn fail_raster_for_test(p: Program, glyph_bounds: Bounds<Pixels>, window: &Window, cx: &mut App) {
    if !cx.has_global::<Artwork>() {
        let cache = Artwork::start(cx);
        cx.set_global(cache);
    }
    Artwork::finish(key_for_bounds(p, glyph_bounds, window), None, cx);
}

/// Paints artwork into the glyph box. False means the caller must paint its fallback in this frame.
pub(crate) fn paint(p: Program, glyph_bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    paint_ready(key_for_bounds(p, glyph_bounds, window), cx, |image| {
        window.paint_image(glyph_bounds, glyph_bounds, Default::default(), image, 0, false)
    })
}

fn paint_ready(key: Key, cx: &mut App, draw: impl FnOnce(Arc<RenderImage>) -> anyhow::Result<()>) -> bool {
    let Some(image) = Artwork::frame(key, cx) else { return false };
    match draw(image) {
        Ok(()) => true,
        Err(err) => {
            // An atlas belongs to a window. Don't mark the shared raster as
            // failed if another window (or a later frame) can still draw it.
            if let Some(Frame::Ready { atlas_error, .. }) = cx.global_mut::<Artwork>().frames.get_mut(&key)
                && !std::mem::replace(atlas_error, true)
            {
                eprintln!("rex-gui: could not paint {} artwork at {} px: {err}", key.0.key(), key.1);
            }
            false
        }
    }
}

pub(super) fn parse(bytes: &[u8], allow_png: bool) -> Option<usvg::Tree> {
    // Rclone and Fastlane declare SVG 1.1. roxmltree does not fetch its
    // external subset; accept that declaration without allowing entity definitions.
    const SVG_11: &str = r#" svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">"#;
    let text = std::str::from_utf8(bytes).ok()?;
    let allow_dtd = text.split_once("<!DOCTYPE").is_some_and(|(_, declaration)| {
        declaration.strip_prefix(SVG_11).is_some_and(|body| !body.contains("<!DOCTYPE"))
    });
    let xml =
        roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd, ..Default::default() })
            .ok()?;
    const SVG_NS: &str = "http://www.w3.org/2000/svg";
    let internal_ref = |href: &str| {
        href.strip_prefix('#')
            .is_some_and(|id| !id.is_empty() && xml.descendants().any(|target| target.attribute("id") == Some(id)))
    };
    // usvg also accepts unqualified SVG elements, as found in btop.
    for node in xml.descendants().filter(|n| n.is_element() && matches!(n.tag_name().namespace(), None | Some(SVG_NS)))
    {
        let tag = node.tag_name().name();
        if matches!(tag, "text" | "foreignObject" | "script") {
            return None;
        }
        if let Some(href) = node.attributes().find(|a| a.name() == "href").map(|a| a.value()) {
            let embedded = allow_png && tag == "image" && href.starts_with("data:image/png;base64,");
            if !internal_ref(href) && !embedded {
                return None;
            }
        }
        // CSS references can be in presentation attributes or a stylesheet.
        let css = node.attributes().filter(|a| a.name() != "href").map(|a| a.value());
        for value in css.chain((tag == "style").then(|| node.text()).flatten()) {
            let lower = value.to_ascii_lowercase();
            if lower.contains("@import") {
                return None;
            }
            for (start, _) in lower.match_indices("url(") {
                let (reference, _) = value[start + 4..].split_once(')')?;
                if !internal_ref(reference.trim().trim_matches(['\'', '"'])) {
                    return None;
                }
            }
        }
    }
    let unsupported = AtomicBool::new(false);
    let options = usvg::Options {
        fontdb: Default::default(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|mime, data, _| {
                if allow_png && mime == "image/png" {
                    Some(usvg::ImageKind::PNG(data))
                } else {
                    unsupported.store(true, Ordering::Relaxed);
                    None
                }
            }),
            resolve_string: Box::new(|_, _| {
                unsupported.store(true, Ordering::Relaxed);
                None
            }),
        },
        ..usvg::Options::default()
    };
    // Keep the root intact: usvg uses btop's width and height in place of a
    // viewBox and lets Tilt's paths inherit the root's fill="none".
    let tree = usvg::Tree::from_xmltree(&xml, &options).ok()?;
    (tree.root().has_children() && !unsupported.load(Ordering::Relaxed)).then_some(tree)
}

pub(super) fn raster(tree: &usvg::Tree, bucket: u32) -> Option<Vec<u8>> {
    let mut pix = Pixmap::new(bucket, bucket)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let side = bucket as f32;
    let scale = side / w.max(h);
    let fit = Transform::from_scale(scale, scale).post_translate((side - scale * w) / 2., (side - scale * h) / 2.);
    resvg::render(tree, fit, &mut pix.as_mut());
    if w != h {
        // The square pixmap clips the long axis only. Keep the other margins
        // transparent even when a path extends past the original viewport.
        let viewport = PathBuilder::from_rect(Rect::from_xywh(0., 0., w, h)?);
        let mut clip = Mask::new(bucket, bucket)?;
        clip.fill_path(&viewport, FillRule::Winding, true, fit);
        pix.apply_mask(&clip);
    }
    let mut bytes = pix.take();
    if !bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0) {
        return None;
    }
    for pixel in bytes.as_chunks_mut::<4>().0 {
        swap_rgba_pa_to_bgra(pixel);
    }
    Some(bytes)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
