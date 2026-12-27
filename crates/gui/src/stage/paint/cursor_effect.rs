//! A single short-lived effect follows real cell changes in the focused pane.

use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::{motion::Style, settings::CursorShader, theme::alpha, workspace::Workspace};

mod pattern;
use pattern::{Jump, Mark};

pub struct Trail {
    from: Point<Pixels>,
    to: Bounds<Pixels>,
    start: Instant,
    shader: CursorShader,
}

impl Workspace {
    pub(super) fn update_trail(&mut self, focused: Option<&str>, now: Instant) {
        let here = focused.and_then(|block| {
            let grid = self.surface.painted_grids.get(block)?;
            // Scrolling the view or reflowing a resize preview is not cursor motion.
            if grid.fraction > 0.0 || grid.projected {
                return None;
            }
            let c = self.terminals.get(block)?.frame.cursor?;
            let origin = grid.origin + point(grid.cell_w * f32::from(c.col), grid.line_h * f32::from(c.row));
            Some((block.to_owned(), (c.col, c.row), Bounds::new(origin, size(grid.cell_w, grid.line_h))))
        });
        let previous = self.surface.cursor_at.take();
        let moved =
            matches!((&here, &previous), (Some((block, cell, _)), Some((was, old, _))) if block != was || cell != old);
        if moved {
            self.reset_cursor_blink_at(now);
        }
        let shader = self.settings.cursor_shader;
        self.surface.trail = match (&here, &previous) {
            (Some((block, _, to)), Some((was, _, from)))
                if block == was && self.settings.cursor_trail && self.motion != Style::Off =>
            {
                if moved {
                    Some(Trail { from: from.center(), to: *to, start: now, shader })
                } else {
                    self.surface
                        .trail
                        .take()
                        .filter(|trail| trail.shader == shader && trail.to == *to && trail.progress(now) < 1.0)
                }
            }
            _ => None,
        };
        self.surface.cursor_at = here;
    }
}

impl Trail {
    fn progress(&self, now: Instant) -> f32 {
        let duration = match self.shader {
            CursorShader::Warp => Duration::from_millis(150),
            CursorShader::Frozen => Duration::from_millis(320),
            _ => Duration::from_millis(220),
        };
        now.saturating_duration_since(self.start).as_secs_f32() / duration.as_secs_f32()
    }

    pub(super) fn paint(&self, now: Instant, cursor: u32, accent: u32, window: &mut Window) {
        let head = self.to.center();
        let delta = head - self.from;
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        let length = dx.hypot(dy);
        if length < 1.0 {
            return;
        }
        let axis = delta * (1.0 / length);
        let normal = point(-axis.y, axis.x);
        let at = |x: f32, y: f32| head + axis * x + normal * y;
        let angle = || dx.atan2(-dy).to_degrees().rem_euclid(360.0);
        let jump =
            Jump { length, width: self.to.size.width.as_f32(), height: self.to.size.height.as_f32(), cursor, accent };
        jump.draw(self.shader, self.progress(now), |mark, [a, b], opacity| {
            let ink = alpha(a, opacity);
            let mut path = PathBuilder::fill();
            match mark {
                Mark::Ribbon { start, end, offset, tail, head } => {
                    path.move_to(at(start, offset + tail));
                    path.line_to(at(end, offset + head));
                    path.line_to(at(end, offset - head));
                    if tail > 0.0 {
                        path.line_to(at(start, offset - tail));
                    }
                }
                Mark::Diamond { x, y, width, height } => {
                    path.move_to(at(x - width, y));
                    path.line_to(at(x, y + height));
                    path.line_to(at(x + width, y));
                    path.line_to(at(x, y - height));
                }
                Mark::Dot { x, y, radius } => {
                    let bounds = Bounds::new(at(x, y), size(px(0.0), px(0.0))).dilate(px(radius));
                    window.paint_quad(fill(bounds, ink).corner_radii(px(radius)));
                    return;
                }
            }
            path.close();
            if let Ok(path) = path.build() {
                let fill = if a == b {
                    ink.into()
                } else {
                    linear_gradient(angle(), linear_color_stop(ink, 0.0), linear_color_stop(alpha(b, opacity), 1.0))
                };
                window.paint_path(path, fill);
            }
        });
    }
}
