//! The robot an empty session shows, raised out of the window and lit from
//! the top left.
//!
//! GPUI can't blur a path, so the soft layers are images, blurred once per
//! display scale. They are black or white in every theme, which only sets their
//! strength. The body is a tinted mask. Both keep the figure clear over a
//! translucent window.

use std::sync::Arc;

use gpui_kit::{prelude::*, *};
use image::{Frame, GrayImage, RgbaImage, imageops};
use resvg::tiny_skia::{Pixmap, Transform};

use crate::{contrast::luminance, theme::alpha};

const SOURCE: &str = include_str!("../assets/empty/robot.svg");
const SHOWN: &str = r##"<use href="#body"/>"##;
const RAMP: &str = r#"<stop/><stop offset="1" stop-opacity="0"/>"#;
const HALF: &str = r#"opacity=".5""#;
const PREFIX: &str = "empty/robot-";
/// The text gamma the renderer uses unless its environment overrides it.
const RENDERER_GAMMA: f32 = 1.8;

const WIDTH: f32 = 212.0;
const HEIGHT: f32 = 184.0;
/// Room in the masks for the shadow to fade out, above and below the space the figure takes.
const FADE_TOP: f32 = 8.0;
const FADE_BOTTOM: f32 = 2.0;
/// How much of a column the figure takes.
pub(crate) const FIGURE_HEIGHT: f32 = HEIGHT - FADE_TOP - FADE_BOTTOM;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    Glow,
    Body,
    Shade,
    Light,
    Flat,
}

#[derive(Clone, Copy)]
enum Shape {
    Robot,
    Eye,
}

impl Shape {
    const ALL: [Self; 2] = [Self::Robot, Self::Eye];

    fn id(self) -> &'static str {
        match self {
            Self::Robot => "solid",
            Self::Eye => "eye",
        }
    }

    /// The part of the picture its blurs reach: left, top, width and height.
    fn area(self) -> [f32; 4] {
        match self {
            Self::Robot => [0.0, 0.0, WIDTH, HEIGHT],
            Self::Eye => [96.0, 56.0, 40.0, 40.0],
        }
    }
}

/// A shape blurred and moved, then kept inside or outside its own outline.
struct Blur {
    shape: Shape,
    deviation: f32,
    shift: f32,
    inside: bool,
    strength: f32,
    /// The strength where the blur covers the shape.
    floor: f32,
}

const OUTSIDE: Blur =
    Blur { shape: Shape::Robot, deviation: 5.0, shift: -4.0, inside: false, strength: 1.0, floor: 0.0 };
const INSIDE: Blur = Blur { inside: true, ..OUTSIDE };
/// The soft layers and what adds up to each, lit from the top left.
const SOFT: [(Layer, &[Blur]); 3] = [
    (Layer::Glow, &[OUTSIDE]),
    (
        Layer::Shade,
        &[
            Blur { shift: 4.0, ..OUTSIDE },
            Blur { deviation: 3.5, shift: -3.0, strength: 0.55, ..INSIDE },
            Blur { shape: Shape::Eye, deviation: 3.0, shift: 3.2, floor: 0.2, ..INSIDE },
        ],
    ),
    (
        Layer::Light,
        &[
            Blur { deviation: 2.0, shift: 2.2, strength: 0.8, ..INSIDE },
            Blur { shape: Shape::Eye, deviation: 2.2, shift: -2.4, ..INSIDE },
        ],
    ),
];

/// Names the mask for a tint as bright as `ink`, in percent.
fn mask_path(shape: &str, ink: u32) -> SharedString {
    format!("{PREFIX}{shape}-{:.0}.svg", brightness(ink) * 100.0).into()
}

/// The weights the renderer gives a tint when it picks a coverage curve.
fn brightness(ink: u32) -> f32 {
    let channel = |shift: u32| ((ink >> shift) & 0xff) as f32 / 255.0;
    0.30 * channel(16) + 0.59 * channel(8) + 0.11 * channel(0)
}

/// What the renderer draws for a mask's coverage. It treats every mask as
/// text and thickens it, by more for a dark tint.
fn drawn(coverage: f32, brightness: f32) -> f32 {
    let [x, y, z, w] = get_gamma_correction_ratios(RENDERER_GAMMA);
    let contrast = (4.0 * (0.75 - brightness)).clamp(0.0, 1.0);
    let a = coverage * (contrast + 1.0) / (coverage * contrast + 1.0);
    a + a * (1.0 - a) * ((x * brightness + y) * a + z * brightness + w)
}

/// The mask values that come out of [`drawn`] as an even ramp.
fn ink_table(brightness: f32) -> Vec<f32> {
    const STEPS: u8 = 32;
    let coverage = |target: f32| {
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..16 {
            let middle = (low + high) / 2.0;
            if drawn(middle, brightness) < target { low = middle } else { high = middle }
        }
        high
    };
    (0..=STEPS).map(|step| if step == 0 { 0.0 } else { coverage(f32::from(step) / f32::from(STEPS)) }).collect()
}

/// The mask at `path`, when it is one of the robot's.
pub(crate) fn load(path: &str) -> Option<Vec<u8>> {
    let (shape, percent) = path.strip_prefix(PREFIX)?.strip_suffix(".svg")?.split_once('-')?;
    if !["body", "flat"].contains(&shape) {
        return None;
    }
    let table = ink_table(f32::from(percent.parse::<u8>().ok()?.min(100)) / 100.0);
    let last = table.len() - 1;
    let ramp: String = (0..=last)
        .map(|step| {
            format!(r#"<stop offset="{}" stop-opacity="{:.4}"/>"#, step as f32 / last as f32, table[last - step])
        })
        .collect();
    let half = format!(r#"opacity="{:.4}""#, table[last / 2]);
    Some(showing(shape).replace(RAMP, &ramp).replace(HALF, &half).into_bytes())
}

fn showing(shape: &str) -> String {
    SOURCE.replace(SHOWN, &format!(r##"<use href="#{shape}"/>"##))
}

/// How much of each pixel a shape covers.
fn covered(shape: Shape, scale: f32) -> Option<GrayImage> {
    let tree = usvg::Tree::from_str(&showing(shape.id()), &usvg::Options::default()).ok()?;
    let [left, top, width, height] = shape.area().map(|side| (side * scale).round());
    let mut pixels = Pixmap::new(width as u32, height as u32)?;
    resvg::render(&tree, Transform::from_scale(scale, scale).post_translate(-left, -top), &mut pixels.as_mut());
    let coverage = pixels.pixels().iter().map(|pixel| pixel.alpha()).collect();
    GrayImage::from_raw(pixels.width(), pixels.height(), coverage)
}

/// The two points nearest each pixel along one side, and how far it is from the first.
fn nearest(pixels: u32, points: u32, shift: f32, scale: f32) -> Vec<(u32, u32, f32)> {
    let last = points - 1;
    (0..pixels)
        .map(|pixel| {
            let at = ((pixel as f32 + 0.5) / scale - shift - 0.5).clamp(0.0, last as f32);
            (at as u32, (at as u32 + 1).min(last), at.fract())
        })
        .collect()
}

/// The soft layers in black or white, one pixel to each of the display's.
/// Blurs hold no detail, so they are made at one pixel to a point and enlarged.
fn soft_images(scale: f32) -> Option<Soft<RgbaImage>> {
    let mut shapes = Vec::new();
    for shape in Shape::ALL {
        shapes.push((covered(shape, scale)?, covered(shape, 1.0)?));
    }
    let [width, height] = [WIDTH, HEIGHT].map(|side| (side * scale).round() as u32);
    let draw = |(layer, blurs): &(Layer, &[Blur])| {
        let ink = if *layer == Layer::Shade { 0 } else { 255 };
        let mut image = RgbaImage::from_pixel(width, height, image::Rgba([ink, ink, ink, 0]));
        for blur in *blurs {
            let (outline, points) = &shapes[blur.shape as usize];
            add(&mut image, blur, outline, &imageops::blur(points, blur.deviation), scale);
        }
        (*layer, image)
    };
    Some(SOFT.iter().map(draw).collect())
}

fn add(image: &mut RgbaImage, blur: &Blur, outline: &GrayImage, points: &GrayImage, scale: f32) {
    let mix = |from: f32, to: f32, part: f32| from + (to - from) * part;
    let [left, top] = [0, 1].map(|side| (blur.shape.area()[side] * scale).round() as usize);
    let columns = nearest(outline.width(), points.width(), blur.shift, scale);
    let rows = nearest(outline.height(), points.height(), blur.shift, scale);
    let wide = image.width() as usize;
    let row_of = |y: u32| &points.as_raw()[(y * points.width()) as usize..][..points.width() as usize];
    let pixels = image.as_chunks_mut::<4>().0;
    for (y, (outline, (above, below, down))) in
        outline.as_raw().chunks_exact(outline.width() as usize).zip(rows).enumerate()
    {
        let (above, below) = (row_of(above), row_of(below));
        let shown = &mut pixels[(top + y) * wide + left..][..outline.len()];
        for ((pixel, outline), &(before, after, along)) in shown.iter_mut().zip(outline).zip(&columns) {
            let across = |row: &[u8]| mix(f32::from(row[before as usize]), f32::from(row[after as usize]), along);
            let blurred = mix(across(above), across(below), down) / 255.0;
            let outline = f32::from(*outline) / 255.0;
            let kept =
                if blur.inside { outline * (1.0 - (1.0 - blur.floor) * blurred) } else { (1.0 - outline) * blurred };
            pixel[3] = pixel[3].saturating_add((kept * blur.strength * 255.0).round() as u8);
        }
    }
}

type Soft<Image> = Vec<(Layer, Image)>;

/// The soft layers at each display scale that has shown them.
#[derive(Default)]
struct SoftImages(Vec<(f32, Soft<Arc<RenderImage>>)>);

impl Global for SoftImages {}

impl SoftImages {
    fn get(&mut self, layer: Layer, scale: f32) -> Option<Arc<RenderImage>> {
        if !self.0.iter().any(|(made, _)| *made == scale) {
            let images = soft_images(scale)?.into_iter();
            let images = images.map(|(layer, image)| (layer, Arc::new(RenderImage::new([Frame::new(image)]))));
            self.0.push((scale, images.collect()));
        }
        let (_, images) = self.0.iter().find(|(made, _)| *made == scale)?;
        images.iter().find(|(made, _)| *made == layer).map(|(_, image)| image.clone())
    }
}

/// How strongly each layer shows on a window color.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Relief {
    shadow: f32,
    highlight: f32,
    lift: f32,
    lift_to: u32,
}

impl Relief {
    /// Black barely shows on a dark window and white barely shows on a light
    /// one, so each gets stronger where it has less room.
    fn on(window: u32, text: u32) -> Self {
        let y = luminance(window);
        let lightness = if y > 0.008856 { 1.16 * y.cbrt() - 0.16 } else { 9.033 * y };
        let toward_light = (lightness / 0.88).min(1.0).powi(4);
        let (lift, lift_to) =
            if luminance(text) > y { (0.15, glowing(window, text)) } else { (0.13 + 0.27 * toward_light, 0xffffff) };
        Self {
            shadow: (0.29 + 0.76 * (-lightness / 0.17).exp()).min(0.9),
            highlight: 0.29 + 0.71 * toward_light,
            lift,
            lift_to,
        }
    }
}

/// The text color with the window's hue added. Text alone would lift a
/// colored window toward gray.
fn glowing(window: u32, text: u32) -> u32 {
    let channel = |shift: u32| {
        let of = |c: u32| ((c >> shift) & 0xff) as f32;
        (2.0 * of(window) + 0.6 * of(text)).min(255.0) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// The layers from back to front, each with its tint and strength.
pub(crate) fn layers(window: u32, text: u32, faint: u32, high_contrast: bool) -> Vec<(Layer, u32, f32)> {
    if high_contrast {
        return vec![(Layer::Flat, faint, 1.0)];
    }
    let relief = Relief::on(window, text);
    vec![
        (Layer::Glow, 0xffffff, relief.highlight),
        (Layer::Body, relief.lift_to, relief.lift),
        (Layer::Shade, 0x000000, relief.shadow),
        (Layer::Light, 0xffffff, relief.highlight),
    ]
}

/// Decoration only: it has no accessibility node and takes no input.
pub(crate) fn raised_robot(layers: Vec<(Layer, u32, f32)>, window: &Window, cx: &mut App) -> Div {
    let scale = window.scale_factor();
    let layers = layers.into_iter().filter_map(|(layer, ink, strength)| {
        let mask = |shape| over_figure(svg().path(mask_path(shape, ink)).text_color(alpha(ink, strength)));
        Some(match layer {
            Layer::Body => mask("body").into_any_element(),
            Layer::Flat => mask("flat").into_any_element(),
            Layer::Glow | Layer::Shade | Layer::Light => {
                let image = cx.default_global::<SoftImages>().get(layer, scale)?;
                over_figure(img(image).object_fit(ObjectFit::Fill).opacity(strength)).into_any_element()
            }
        })
    });
    div().flex_none().relative().w(px(WIDTH)).h(px(FIGURE_HEIGHT)).children(layers)
}

fn over_figure<E: Styled>(layer: E) -> E {
    layer.absolute().top(px(-FADE_TOP)).left_0().w(px(WIDTH)).h(px(HEIGHT))
}

#[cfg(test)]
mod tests;
