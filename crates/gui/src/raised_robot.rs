//! The robot an empty session shows, raised out of the window and lit from
//! the top left.
//!
//! GPUI can't blur a path, so `robot.svg` holds each soft layer as an alpha
//! mask. The atlas rasterizes a mask once per display scale, and each one is
//! drawn as a tint, which keeps the figure clear over a translucent window.

use gpui_kit::{prelude::*, *};

use crate::{
    contrast::luminance,
    theme::{Theme, alpha},
};

const SOURCE: &str = include_str!("../assets/empty/robot.svg");
const SHOWN: &str = r##"<use href="#glow"/>"##;
const INK_TABLE: &str = r#"tableValues="0 1""#;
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
enum Layer {
    Glow,
    Body,
    Shade,
    Light,
    Flat,
}

impl Layer {
    const ALL: [Self; 5] = [Self::Glow, Self::Body, Self::Shade, Self::Light, Self::Flat];

    fn key(self) -> &'static str {
        match self {
            Self::Glow => "glow",
            Self::Body => "body",
            Self::Shade => "shade",
            Self::Light => "light",
            Self::Flat => "flat",
        }
    }

    /// Names the mask for a tint as bright as `ink`, in percent.
    fn path(self, ink: u32) -> SharedString {
        format!("{PREFIX}{}-{:.0}.svg", self.key(), brightness(ink) * 100.0).into()
    }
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
    let (key, percent) = path.strip_prefix(PREFIX)?.strip_suffix(".svg")?.split_once('-')?;
    let layer = Layer::ALL.into_iter().find(|layer| layer.key() == key)?;
    let brightness = f32::from(percent.parse::<u8>().ok()?.min(100)) / 100.0;
    let table: Vec<_> = ink_table(brightness).iter().map(|value| format!("{value:.4}")).collect();
    let svg = SOURCE
        .replace(SHOWN, &format!(r##"<use href="#{}"/>"##, layer.key()))
        .replace(INK_TABLE, &format!(r#"tableValues="{}""#, table.join(" ")));
    Some(svg.into_bytes())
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
fn layers(window: u32, text: u32, faint: u32, high_contrast: bool) -> Vec<(Layer, u32, f32)> {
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
pub(crate) fn raised_robot(theme: &Theme, high_contrast: bool) -> Div {
    let masks =
        layers(theme.chrome, theme.text, theme.faint, high_contrast).into_iter().map(|(layer, ink, strength)| {
            svg()
                .path(layer.path(ink))
                .absolute()
                .top(px(-FADE_TOP))
                .left_0()
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .text_color(alpha(ink, strength))
        });
    div().flex_none().relative().w(px(WIDTH)).h(px(FIGURE_HEIGHT)).children(masks)
}

#[cfg(test)]
mod tests;
