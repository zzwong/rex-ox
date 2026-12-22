//! The opening's pictures: the robot cut out of the app icon, the outline of
//! that cut, and the light on him.

use std::sync::Arc;

use anyhow::Context as _;
use gpui_kit::*;
use image::{Frame, ImageFormat, Rgba, RgbaImage};
use serde::Deserialize;

/// The app icon without its frame, cut along [`OUTLINE`], its base fading to nothing.
const ROBOT: &[u8] = include_bytes!("../../../assets/opening/robot.png");
const OUTLINE: &str = include_str!("../../../assets/opening/robot-outline.json");

/// The side of the icon's square in the opening, in every window.
pub(super) const SIDE: f32 = 330.0;
/// The middle of that square from the middle of the window. The robot stands
/// off the middle of his icon, so this is what centers him.
const PLACE: Point<f32> = Point { x: 9.0, y: 20.0 };

/// How far past the window the hole grows. He ends 13 times his size in a
/// 1000 by 800 window, so the last of the edge is gone a few frames before the
/// end instead of creeping out of a corner.
const PAST_THE_WINDOW: f32 = 1.756;

/// The glow's reach from the middle of the window.
pub(super) const GLOW: Size<f32> = Size { width: 620.0, height: 470.0 };
const GLOW_PEAK: f32 = 0.30;
const GLOW_STOPS: [(f32, [f32; 3], f32); 4] = [
    (0.0, [226.0, 110.0, 36.0], 1.0),
    (0.28, [200.0, 88.0, 28.0], 0.62),
    (0.56, [150.0, 58.0, 20.0], 0.27),
    (1.0, [150.0, 58.0, 20.0], 0.0),
];

#[derive(Deserialize)]
struct OutlineFile {
    growth_centre: [f32; 2],
    outline: Vec<[f32; 2]>,
}

/// The robot's edge, in points of the opening from his eye.
#[derive(Clone)]
pub(super) struct Outline {
    /// The eye, from the middle of the window.
    eye: Point<f32>,
    edge: Arc<[Point<f32>]>,
}

impl Outline {
    pub fn eye_in(&self, window: Bounds<Pixels>) -> Point<Pixels> {
        window.center() + point(px(self.eye.x), px(self.eye.y))
    }

    /// The outline in `window`, `scale` times its size about the eye.
    pub fn at(&self, window: Bounds<Pixels>, scale: f32) -> Vec<Point<Pixels>> {
        let eye = self.eye_in(window);
        self.edge.iter().map(|p| eye + point(px(p.x * scale), px(p.y * scale))).collect()
    }

    /// The scale the hole ends at, with every part of the edge outside
    /// `window`. A corner inside the outline isn't enough: the edge has hollows
    /// between his horns and under his chin.
    pub fn covering(&self, window: Bounds<Pixels>) -> f32 {
        let eye = self.eye_in(window);
        let reach = |at: f32, low: Pixels, high: Pixels| match at {
            at if at > 0.0 => high.as_f32() / at,
            at if at < 0.0 => low.as_f32() / at,
            _ => f32::INFINITY,
        };
        let leaves = |p: &Point<f32>| {
            let across = reach(p.x, window.left() - eye.x, window.right() - eye.x);
            across.min(reach(p.y, window.top() - eye.y, window.bottom() - eye.y))
        };
        self.edge.iter().map(leaves).fold(1.0, f32::max) * PAST_THE_WINDOW
    }
}

/// How the robot is lit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Light {
    /// The eye, from out to lit.
    pub eye: f32,
    /// How far the light has spread from the eye.
    pub spread: f32,
}

pub(super) struct Art {
    robot: RgbaImage,
    /// The eye, as fractions of the picture.
    eye: Point<f32>,
    pub outline: Outline,
}

impl Art {
    pub fn load() -> anyhow::Result<Self> {
        let robot = image::load_from_memory_with_format(ROBOT, ImageFormat::Png)?.into_rgba8();
        let file: OutlineFile = serde_json::from_str(OUTLINE).context("the robot's outline")?;
        let [x, y] = file.growth_centre;
        let edge = file.outline.iter().map(|[px, py]| point((px - x) * SIDE, (py - y) * SIDE)).collect();
        let eye = point(PLACE.x + (x - 0.5) * SIDE, PLACE.y + (y - 0.5) * SIDE);
        Ok(Self { robot, eye: point(x, y), outline: Outline { eye, edge } })
    }

    /// Where the picture goes, `scale` times its size about the eye.
    pub fn robot_in(&self, window: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
        let side = SIDE * scale;
        let origin = self.outline.eye_in(window) - point(px(self.eye.x * side), px(self.eye.y * side));
        Bounds { origin, size: size(px(side), px(side)) }
    }

    pub fn robot(&self, light: Light) -> Arc<RenderImage> {
        // The farthest corner of the picture from the eye.
        let far = (self.eye.x.max(1.0 - self.eye.x)).hypot(self.eye.y.max(1.0 - self.eye.y));
        let (near, end) = (light.spread * 0.46 * far, (0.08 + light.spread * 1.05) * far);
        let side = self.robot.width() as f32;
        let mut out = self.robot.clone();
        for (x, y, pixel) in out.enumerate_pixels_mut() {
            let Rgba([r, g, b, a]) = *pixel;
            if a == 0 {
                continue;
            }
            let from_eye = point((x as f32 + 0.5) / side - self.eye.x, (y as f32 + 0.5) / side - self.eye.y);
            let distance = from_eye.x.hypot(from_eye.y);
            let lit = light.eye * ((end - distance) / (end - near)).clamp(0.0, 1.0);
            // An eye that is out: darker than the dark robot, with a trace of its curve.
            let lens = (1.0 - light.eye) * ((0.053 - distance) * side).clamp(0.0, 1.0);
            let curve = ((from_eye.x + 0.0106).hypot(from_eye.y + 0.0159) / 0.083).min(1.0);
            let color = [r, g, b].map(f32::from);
            let grey = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
            let out_eye = [mix(17.0, 6.0, curve), mix(10.0, 3.0, curve), mix(6.0, 2.0, curve)];
            let shade = |i: usize| {
                let dark = mix(grey, color[i], 0.7) * 0.10;
                mix(mix(dark, color[i], lit), out_eye[i], lens).round() as u8
            };
            // Render images are BGRA.
            *pixel = Rgba([shade(2), shade(1), shade(0), a]);
        }
        Arc::new(RenderImage::new([Frame::new(out)]))
    }
}

/// The light behind the robot, for the box [`GLOW`] reaches. It is smooth, so
/// a small picture drawn large looks the same as a large one.
pub(super) fn glow(strength: f32) -> Arc<RenderImage> {
    const SCALE: f32 = 10.0;
    let (width, height) = ((GLOW.width * 2.0 / SCALE) as u32, (GLOW.height * 2.0 / SCALE) as u32);
    let picture = RgbaImage::from_fn(width, height, |x, y| {
        let from_middle = |i: u32, n: u32| (i as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let at = from_middle(x, width).hypot(from_middle(y, height)).min(1.0);
        let next = GLOW_STOPS.iter().position(|stop| at <= stop.0).unwrap_or(3).max(1);
        let ((a, from, a_alpha), (b, to, b_alpha)) = (GLOW_STOPS[next - 1], GLOW_STOPS[next]);
        let t = (at - a) / (b - a);
        let color = |i: usize| mix(from[i], to[i], t).round() as u8;
        let alpha = mix(a_alpha, b_alpha, t) * GLOW_PEAK * strength * 255.0;
        Rgba([color(2), color(1), color(0), alpha.round() as u8])
    });
    Arc::new(RenderImage::new([Frame::new(picture)]))
}

fn mix(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}
