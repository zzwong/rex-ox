//! The destination is (0, 0). X follows the jump and Y runs across it, in logical pixels.

use crate::{motion::ease_out_cubic, settings::CursorShader};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mark {
    Ribbon { start: f32, end: f32, offset: f32, tail: f32, head: f32 },
    Dot { x: f32, y: f32, radius: f32 },
    Diamond { x: f32, y: f32, width: f32, height: f32 },
}

pub(super) struct Jump {
    pub length: f32,
    pub width: f32,
    pub height: f32,
    pub cursor: u32,
    pub accent: u32,
}

impl Jump {
    /// Bound the paint work per frame even for a jump across the whole screen.
    pub fn draw(&self, shader: CursorShader, t: f32, mut draw: impl FnMut(Mark, [u32; 2], f32)) {
        use CursorShader::*;
        use Mark::*;

        let e = ease_out_cubic(t);
        let fade = 1.0 - t;
        let r = self.height.max(self.width) * 0.5;
        let length = self.length;
        let cursor = self.cursor;
        let ribbon = |start, tail, head| Ribbon { start, end: 0.0, offset: 0.0, tail, head };
        match shader {
            Warp => {
                let remaining = length * (1.0 - e);
                if remaining >= 1.0 {
                    let width = (self.height * (1.0 - e * 0.6)).max(self.width) * 0.5;
                    draw(ribbon(-remaining, 0.0, width), [cursor; 2], 0.45 * (1.0 - e));
                }
            }
            Sweep => {
                let start = -length * fade;
                let end = (start + length * 0.35).min(0.0);
                draw(Ribbon { start, end, offset: 0.0, tail: r, head: r }, [cursor; 2], 0.23 * fade);
                let edge = (end - r * 0.25).max(start);
                draw(Ribbon { start: edge, end, offset: 0.0, tail: r, head: r }, [cursor; 2], 0.6 * fade);
            }
            Comet => {
                let x = -length * (1.0 - e);
                draw(Dot { x, y: 0.0, radius: r }, [cursor; 2], 0.18 * fade);
                for i in 0..8 {
                    let lag = i as f32 / 8.0;
                    let x = x - lag * length.min(7.0 * r);
                    if x < -length {
                        break;
                    }
                    draw(Dot { x, y: 0.0, radius: r * 0.55 * (1.0 - lag) }, [cursor; 2], 0.8 * (1.0 - lag) * fade);
                }
            }
            Blaze | BlazeTapered | BlazeNoTrail => {
                let heat = [0xff4322, 0xffcf54];
                let remaining = length * fade * fade;
                if shader != BlazeNoTrail {
                    let tail = if shader == BlazeTapered { 0.0 } else { r * 0.75 };
                    draw(ribbon(-remaining, tail, r * 0.75), heat, 0.48 * fade);
                    draw(ribbon(-remaining * 0.8, tail * 0.35, r * 0.3), [0xffaf29, 0xfff4b0], 0.66 * fade);
                }
                for i in 0..10 {
                    let fraction = i as f32 / 10.0;
                    let (sin, cos) = (fraction * std::f32::consts::TAU).sin_cos();
                    let reach = r * (0.9 + e * (1.2 + 0.6 * cos));
                    let (x, y) = match shader {
                        BlazeNoTrail => (cos * reach, sin * reach),
                        BlazeTapered => (-remaining * fraction, sin * reach * (1.0 - fraction)),
                        _ => (-remaining * fraction, sin * reach),
                    };
                    draw(Dot { x, y, radius: r * (0.09 + 0.1 * fade) }, [heat[i % 2]; 2], 0.85 * fade);
                }
            }
            Rainbow => {
                let colors = [0xff4058, 0xff982e, 0xffdc40, 0x42df72, 0x45baff, 0x995cff];
                let half = r / colors.len() as f32;
                for (i, color) in colors.into_iter().enumerate() {
                    let offset = half * (2 * i + 1) as f32 - r;
                    let band = Ribbon { start: -length * fade, end: 0.0, offset, tail: half, head: half };
                    draw(band, [color; 2], 0.65 * fade);
                }
            }
            Gradient => {
                let accent = crate::contrast::readable(self.accent, cursor);
                draw(ribbon(-length, r * 0.7 * fade, r * 0.7 * fade), [accent, cursor], 0.6 * fade);
            }
            Frozen => {
                let count = (length / r).ceil().clamp(1.0, 12.0) as usize;
                for i in 0..count {
                    let at = (i as f32 + 0.5) / count as f32;
                    let size = r * (1.0 - t * (1.6 - at)).max(0.0);
                    if size > 0.5 {
                        let y = if i % 2 == 0 { -0.3 * r } else { 0.3 * r };
                        let shard = Diamond { x: -length * at, y, width: size * 0.45, height: size };
                        draw(shard, [0x4cbaff, 0xe2ffff], 0.72 * fade);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUMP: Jump = Jump { length: 160.0, width: 8.0, height: 20.0, cursor: 0x123456, accent: 0x654321 };

    fn sample(jump: &Jump, shader: CursorShader, t: f32) -> Vec<(Mark, [u32; 2], f32)> {
        let mut marks = Vec::new();
        jump.draw(shader, t, |mark, colors, opacity| marks.push((mark, colors, opacity)));
        marks
    }

    #[test]
    fn warp_keeps_the_cubic_cursor_colored_triangle() {
        let marks = sample(&JUMP, CursorShader::Warp, 0.5);
        let [(Mark::Ribbon { start, end, offset, tail, head }, colors, opacity)] = marks.as_slice() else {
            panic!("{marks:?}");
        };
        assert_eq!((*start, *end, *offset, *tail), (-20.0, 0.0, 0.0, 0.0));
        assert!((*head - 4.75).abs() < 0.001);
        assert_eq!(*colors, [JUMP.cursor; 2]);
        assert_eq!(*opacity, 0.45 / 8.0);
        assert!(sample(&JUMP, CursorShader::Warp, 0.9).is_empty());
    }

    #[test]
    fn each_effect_has_distinct_animated_geometry() {
        let mut seen = Vec::new();
        for &shader in CursorShader::ALL {
            let geometry = |t| sample(&JUMP, shader, t).into_iter().map(|(mark, ..)| mark).collect::<Vec<_>>();
            let marks = geometry(0.25);
            assert!(!marks.is_empty());
            assert_ne!(marks, geometry(0.5), "{shader:?} is static");
            assert!(!seen.contains(&marks), "{shader:?} repeats another effect");
            seen.push(marks);
        }
    }

    #[test]
    fn blaze_without_a_trail_is_local_to_the_destination() {
        let short = Jump { length: 8.0, ..JUMP };
        let long = Jump { length: 2000.0, ..JUMP };
        for t in [0.0, 0.25, 0.75] {
            let marks = sample(&long, CursorShader::BlazeNoTrail, t);
            assert_eq!(marks, sample(&short, CursorShader::BlazeNoTrail, t));
            assert!(marks.iter().all(|(m, ..)| matches!(m, Mark::Dot { x, y, .. } if x.hypot(*y) < 3.0 * JUMP.height)));
        }
    }

    #[test]
    fn painting_stays_bounded_and_gradient_survives_matching_theme_colors() {
        let jump = Jump { length: 4000.0, accent: JUMP.cursor, ..JUMP };
        for &shader in CursorShader::ALL {
            for t in [0.0, 0.2, 0.75, 0.99] {
                let marks = sample(&jump, shader, t);
                assert!(marks.len() <= 12, "{shader:?}");
                for (_, [start, end], opacity) in marks {
                    assert!((0.0..=1.0).contains(&opacity));
                    if shader == CursorShader::Gradient {
                        assert_ne!(start, end);
                        assert_eq!(end, jump.cursor);
                    }
                }
            }
        }
    }
}
