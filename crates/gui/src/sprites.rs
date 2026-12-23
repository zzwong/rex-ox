//! Box-drawing, block-element and Powerline separator characters drawn as shapes.
//! A font's glyphs rarely fill the cell exactly. Sprites meet their neighbours at
//! the cell edges regardless of the font or line height.

use gpui_kit::*;

/// How heavy a box-drawing line from a cell's edge to its centre is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    None,
    Light,
    Heavy,
    Double,
}

/// The most gap a dashed line leaves between its dashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DashGap {
    /// Four pixels, but never less than a light line.
    Four,
    Light,
    Heavy,
}

/// A character drawn as shapes rather than set from the font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sprite {
    /// Box-drawing lines: up, right, down and left.
    Lines([Weight; 4]),
    Dashes {
        vertical: bool,
        heavy: bool,
        count: u8,
        gap: DashGap,
    },
    /// A rounded corner curving towards `dx` (1 right, -1 left) and `dy` (1 down, -1 up).
    Arc {
        dx: i8,
        dy: i8,
    },
    Diagonal {
        /// From the bottom left to the top right.
        rising: bool,
        /// From the top left to the bottom right.
        falling: bool,
    },
    /// A block element, U+2580–U+259F.
    Block(char),
    Separator(Separator),
}

/// Powerline separators, U+E0B0–U+E0BF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Separator {
    Chevron { left: bool, thin: bool },
    Round { left: bool, thin: bool },
    Corner { right: bool, upper: bool },
    Slash { rising: bool },
}

/// U+2500–U+257F as Ghostty draws them: the line from each edge to the centre as
/// `up right down left` (`.` none, `l` light, `h` heavy, `d` double). `....` marks the
/// dashed lines, rounded corners and diagonals, which `Sprite::lookup` names itself.
const BOX_LINES: &str = "\
.l.l .h.h l.l. h.h. .... .... .... .... .... .... .... .... .ll. .hl. .lh. .hh. \
..ll ..lh ..hl ..hh ll.. lh.. hl.. hh.. l..l l..h h..l h..h lll. lhl. hll. llh. \
hlh. hhl. lhh. hhh. l.ll l.lh h.ll l.hl h.hl h.lh l.hh h.hh .lll .llh .hll .hlh \
.lhl .lhh .hhl .hhh ll.l ll.h lh.l lh.h hl.l hl.h hh.l hh.h llll lllh lhll lhlh \
hlll llhl hlhl hllh hhll llhh lhhl hhlh lhhh hlhh hhhl hhhh .... .... .... .... \
.d.d d.d. .dl. .ld. .dd. ..ld ..dl ..dd ld.. dl.. dd.. l..d d..l d..d ldl. dld. \
ddd. l.ld d.dl d.dd .dld .ldl .ddd ld.d dl.l dd.d ldld dldl dddd .... .... .... \
.... .... .... .... ...l l... .l.. ..l. ...h h... .h.. ..h. .h.l l.h. .l.h h.l. ";

/// A shape in cell-local device pixels, from the cell's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// A filled rectangle: left, top, right, bottom. `alpha` scales the color.
    Rect { edges: [f32; 4], alpha: f32 },
    /// An open stroke, or a closed fill when `width` is `None`.
    Path { from: [f32; 2], first: Segment, second: Option<Segment>, width: Option<f32> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line([f32; 2]),
    Cubic { control_a: [f32; 2], control_b: [f32; 2], to: [f32; 2] },
}

impl Shape {
    /// A straight line as a cubic with its controls on the line.
    fn line(from: [f32; 2], to: [f32; 2], width: f32) -> Self {
        let at = |t: f32| [from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t];
        Self::stroke(from, Segment::Cubic { control_a: at(1.0 / 3.0), control_b: at(2.0 / 3.0), to }, width)
    }

    fn stroke(from: [f32; 2], first: Segment, width: f32) -> Self {
        Self::Path { from, first, second: None, width: Some(width) }
    }
}

/// A rectangle, unless it has no area.
fn rect([x0, y0, x1, y1]: [f32; 4], alpha: f32) -> Option<Shape> {
    (x1 > x0 && y1 > y0).then_some(Shape::Rect { edges: [x0, y0, x1, y1], alpha })
}

impl Sprite {
    /// The sprite for `ch`, if it is drawn without the font.
    pub fn lookup(ch: char) -> Option<Self> {
        if let Some(separator) = Separator::lookup(ch) {
            return Some(Self::Separator(separator));
        }
        if ('\u{2580}'..='\u{259f}').contains(&ch) {
            return Some(Self::Block(ch));
        }
        let index = (ch as u32).checked_sub(0x2500).filter(|&i| i < 0x80)? as usize;
        let dashes = |vertical, heavy, count, gap| Self::Dashes { vertical, heavy, count, gap };
        Some(match ch {
            '┄' => dashes(false, false, 3, DashGap::Four),
            '┅' => dashes(false, true, 3, DashGap::Four),
            '┆' => dashes(true, false, 3, DashGap::Four),
            '┇' => dashes(true, true, 3, DashGap::Four),
            '┈' => dashes(false, false, 4, DashGap::Four),
            '┉' => dashes(false, true, 4, DashGap::Four),
            '┊' => dashes(true, false, 4, DashGap::Four),
            '┋' => dashes(true, true, 4, DashGap::Four),
            '╌' => dashes(false, false, 2, DashGap::Light),
            '╍' => dashes(false, true, 2, DashGap::Heavy),
            '╎' => dashes(true, false, 2, DashGap::Heavy),
            '╏' => dashes(true, true, 2, DashGap::Heavy),
            '╭' => Self::Arc { dx: 1, dy: 1 },
            '╮' => Self::Arc { dx: -1, dy: 1 },
            '╯' => Self::Arc { dx: -1, dy: -1 },
            '╰' => Self::Arc { dx: 1, dy: -1 },
            '╱' => Self::Diagonal { rising: true, falling: false },
            '╲' => Self::Diagonal { rising: false, falling: true },
            '╳' => Self::Diagonal { rising: true, falling: true },
            _ => {
                let weight = |b| match b {
                    b'l' => Weight::Light,
                    b'h' => Weight::Heavy,
                    b'd' => Weight::Double,
                    _ => Weight::None,
                };
                let code = &BOX_LINES.as_bytes()[index * 5..index * 5 + 4];
                Self::Lines([weight(code[0]), weight(code[1]), weight(code[2]), weight(code[3])])
            }
        })
    }

    /// The shapes this sprite draws in a cell `w` by `h` device pixels, where `scale` is
    /// device pixels per point, from the cell's top-left corner.
    pub fn shapes(self, w: f32, h: f32, scale: f32) -> Vec<Shape> {
        let cell = Cell { w, h, light: scale.round().max(1.0) };
        match self {
            Self::Lines(lines) => cell.lines(lines),
            Self::Dashes { vertical, heavy, count, gap } => cell.dashes(vertical, heavy, count, gap),
            Self::Arc { dx, dy } => cell.arc(f32::from(dx), f32::from(dy)),
            Self::Diagonal { rising, falling } => cell.diagonal(rising, falling),
            Self::Block(glyph) => cell.block(glyph),
            Self::Separator(separator) => vec![cell.separator(separator)],
        }
    }

    /// Paints the sprite in the cell at `origin`, `cell` points large.
    pub fn paint(self, origin: Point<Pixels>, cell: Size<Pixels>, color: Hsla, window: &mut Window) {
        let scale = window.scale_factor();
        if matches!(self, Self::Separator(_)) {
            let bounds = separator_bounds(origin, cell, scale);
            if !bounds.is_empty() {
                // The mask keeps the outline's antialiased stroke inside the snapped cell.
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    self.paint_shapes(bounds.origin, bounds.size, scale, color, window);
                });
            }
        } else {
            self.paint_shapes(origin, cell, scale, color, window);
        }
    }

    fn paint_shapes(self, origin: Point<Pixels>, cell: Size<Pixels>, scale: f32, color: Hsla, window: &mut Window) {
        let at = |p: [f32; 2]| origin + point(px(p[0] / scale), px(p[1] / scale));
        for shape in self.shapes(cell.width.as_f32() * scale, cell.height.as_f32() * scale, scale) {
            match shape {
                Shape::Rect { edges: [x0, y0, x1, y1], alpha } => {
                    let bounds =
                        Bounds { origin: at([x0, y0]), size: size(px((x1 - x0) / scale), px((y1 - y0) / scale)) };
                    window.paint_quad(fill(bounds, Hsla { a: color.a * alpha, ..color }));
                }
                Shape::Path { from, first, second, width } => {
                    let mut path = width.map_or_else(PathBuilder::fill, |w| PathBuilder::stroke(px(w / scale)));
                    path.move_to(at(from));
                    for segment in [Some(first), second].into_iter().flatten() {
                        match segment {
                            Segment::Line(to) => path.line_to(at(to)),
                            Segment::Cubic { control_a, control_b, to } => {
                                path.cubic_bezier_to(at(to), at(control_a), at(control_b));
                            }
                        }
                    }
                    if width.is_none() {
                        path.close();
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        }
    }
}

impl Separator {
    fn lookup(ch: char) -> Option<Self> {
        Some(match ch {
            '\u{e0b0}'..='\u{e0b3}' => Self::Chevron { left: ch >= '\u{e0b2}', thin: ch as u32 & 1 != 0 },
            '\u{e0b4}'..='\u{e0b7}' => Self::Round { left: ch >= '\u{e0b6}', thin: ch as u32 & 1 != 0 },
            '\u{e0b8}' => Self::Corner { right: false, upper: false },
            '\u{e0ba}' => Self::Corner { right: true, upper: false },
            '\u{e0bc}' => Self::Corner { right: false, upper: true },
            '\u{e0be}' => Self::Corner { right: true, upper: true },
            '\u{e0b9}' | '\u{e0bf}' => Self::Slash { rising: false },
            '\u{e0bb}' | '\u{e0bd}' => Self::Slash { rising: true },
            _ => return None,
        })
    }
}

fn separator_bounds(origin: Point<Pixels>, cell: Size<Pixels>, scale: f32) -> Bounds<Pixels> {
    // Snap both absolute edges like GPUI's background quads, not the width or height alone.
    let snap = |v: Pixels| {
        let device = v.as_f32() * scale;
        px((device.abs() - 0.5).ceil().copysign(device) / scale)
    };
    Bounds::from_corners(origin.map(snap), Bounds::new(origin, cell).bottom_right().map(snap))
}

/// One cell's sprite, laid out in device pixels: lines are whole pixels thick and start
/// on whole pixels, so every cell of a row snaps alike and neighbours meet exactly.
struct Cell {
    /// The cell's size in device pixels.
    w: f32,
    h: f32,
    /// A light line's thickness: one point, in whole device pixels.
    light: f32,
}

impl Cell {
    /// Where a `thick` line centred across `extent` starts, on a whole pixel.
    fn middle(extent: f32, thick: f32) -> f32 {
        ((extent - thick) / 2.0).floor().max(0.0)
    }

    /// Ghostty's `linesChar`: each line runs from its edge to where it meets the others.
    fn lines(&self, [up, right, down, left]: [Weight; 4]) -> Vec<Shape> {
        use Weight::{Double, Heavy, Light, None};
        let (w, h, light) = (self.w, self.h, self.light);
        let heavy = 2.0 * light;
        let h_light_top = Self::middle(h, light);
        let h_light_bottom = h_light_top + light;
        let h_heavy_top = Self::middle(h, heavy);
        let h_heavy_bottom = h_heavy_top + heavy;
        let h_double_top = (h_light_top - light).max(0.0);
        let h_double_bottom = h_light_bottom + light;
        let v_light_left = Self::middle(w, light);
        let v_light_right = v_light_left + light;
        let v_heavy_left = Self::middle(w, heavy);
        let v_heavy_right = v_heavy_left + heavy;
        let v_double_left = (v_light_left - light).max(0.0);
        let v_double_right = v_light_right + light;

        let up_bottom = if left == Heavy || right == Heavy {
            h_heavy_bottom
        } else if left != right || down == up {
            if left == Double || right == Double { h_double_bottom } else { h_light_bottom }
        } else if left == None && right == None {
            h_light_bottom
        } else {
            h_light_top
        };
        let down_top = if left == Heavy || right == Heavy {
            h_heavy_top
        } else if left != right || up == down {
            if left == Double || right == Double { h_double_top } else { h_light_top }
        } else if left == None && right == None {
            h_light_top
        } else {
            h_light_bottom
        };
        let left_right = if up == Heavy || down == Heavy {
            v_heavy_right
        } else if up != down || left == right {
            if up == Double || down == Double { v_double_right } else { v_light_right }
        } else if up == None && down == None {
            v_light_right
        } else {
            v_light_left
        };
        let right_left = if up == Heavy || down == Heavy {
            v_heavy_left
        } else if up != down || right == left {
            if up == Double || down == Double { v_double_left } else { v_light_left }
        } else if up == None && down == None {
            v_light_left
        } else {
            v_light_right
        };

        let mut out = Vec::new();
        match up {
            None => {}
            Light => out.extend(rect([v_light_left, 0.0, v_light_right, up_bottom], 1.0)),
            Heavy => out.extend(rect([v_heavy_left, 0.0, v_heavy_right, up_bottom], 1.0)),
            Double => {
                let left_bottom = if left == Double { h_light_top } else { up_bottom };
                let right_bottom = if right == Double { h_light_top } else { up_bottom };
                out.extend(rect([v_double_left, 0.0, v_light_left, left_bottom], 1.0));
                out.extend(rect([v_light_right, 0.0, v_double_right, right_bottom], 1.0));
            }
        }
        match right {
            None => {}
            Light => out.extend(rect([right_left, h_light_top, w, h_light_bottom], 1.0)),
            Heavy => out.extend(rect([right_left, h_heavy_top, w, h_heavy_bottom], 1.0)),
            Double => {
                let top_left = if up == Double { v_light_right } else { right_left };
                let bottom_left = if down == Double { v_light_right } else { right_left };
                out.extend(rect([top_left, h_double_top, w, h_light_top], 1.0));
                out.extend(rect([bottom_left, h_light_bottom, w, h_double_bottom], 1.0));
            }
        }
        match down {
            None => {}
            Light => out.extend(rect([v_light_left, down_top, v_light_right, h], 1.0)),
            Heavy => out.extend(rect([v_heavy_left, down_top, v_heavy_right, h], 1.0)),
            Double => {
                let left_top = if left == Double { h_light_bottom } else { down_top };
                let right_top = if right == Double { h_light_bottom } else { down_top };
                out.extend(rect([v_double_left, left_top, v_light_left, h], 1.0));
                out.extend(rect([v_light_right, right_top, v_double_right, h], 1.0));
            }
        }
        match left {
            None => {}
            Light => out.extend(rect([0.0, h_light_top, left_right, h_light_bottom], 1.0)),
            Heavy => out.extend(rect([0.0, h_heavy_top, left_right, h_heavy_bottom], 1.0)),
            Double => {
                let top_right = if up == Double { v_light_left } else { left_right };
                let bottom_right = if down == Double { v_light_left } else { left_right };
                out.extend(rect([0.0, h_double_top, top_right, h_light_top], 1.0));
                out.extend(rect([0.0, h_light_bottom, bottom_right, h_double_bottom], 1.0));
            }
        }
        out
    }

    /// Ghostty's dashed lines: `count` dashes per cell that tile into an even line, with
    /// half gaps at both ends of a horizontal cell and a whole gap at the foot of a
    /// vertical one.
    fn dashes(&self, vertical: bool, heavy: bool, count: u8, gap: DashGap) -> Vec<Shape> {
        let light = self.light;
        let thick = if heavy { 2.0 * light } else { light };
        let desired = match gap {
            DashGap::Four => light.max(4.0),
            DashGap::Light => light,
            DashGap::Heavy => 2.0 * light,
        };
        let n = f32::from(count);
        let (along, across) = if vertical { (self.h, self.w) } else { (self.w, self.h) };
        let side = Self::middle(across, thick);
        let span = along.floor();
        if span < 2.0 * n {
            return if vertical {
                let x = Self::middle(self.w, light);
                rect([x, 0.0, x + light, self.h], 1.0).into_iter().collect()
            } else {
                let y = Self::middle(self.h, light);
                rect([0.0, y, self.w, y + light], 1.0).into_iter().collect()
            };
        }
        let gap = desired.min((span / (2.0 * n)).floor());
        let total = span - n * gap;
        let dash = (total / n).floor();
        let mut extra = total - dash * n;
        let mut at = if vertical { 0.0 } else { (gap / 2.0).floor() };
        let mut out = Vec::new();
        for _ in 0..count {
            let mut end = at + dash;
            // Leftover pixels lengthen dashes, which shows less than uneven gaps.
            if extra > 0.0 {
                extra -= 1.0;
                end += 1.0;
            }
            out.extend(if vertical {
                rect([side, at, side + thick, end], 1.0)
            } else {
                rect([at, side, end, side + thick], 1.0)
            });
            at = end + gap;
        }
        out
    }

    /// Ghostty's rounded corner: a curve from the middle of one edge to the middle of the
    /// other. Its straight ends are drawn again as whole-pixel lines over the curve, so
    /// they meet the neighbouring cells' lines exactly.
    fn arc(&self, dx: f32, dy: f32) -> Vec<Shape> {
        let (w, h, light) = (self.w, self.h, self.light);
        let left = Self::middle(w, light);
        let top = Self::middle(h, light);
        let (cx, cy) = (left + light / 2.0, top + light / 2.0);
        let r = (w.min(h) / 2.0).min(if dx > 0.0 { w - cx } else { cx }).min(if dy > 0.0 { h - cy } else { cy });
        // How far the inner control points sit from the corner, as a share of `r`.
        let s = 0.25;
        let mut out = vec![Shape::stroke(
            [cx, cy + dy * r],
            Segment::Cubic {
                control_a: [cx, cy + dy * s * r],
                control_b: [cx + dx * s * r, cy],
                to: [cx + dx * r, cy],
            },
            light,
        )];
        // Within a fifth of `r` of its ends the curve is less than 1% of `r` off straight.
        let (x, y) = ((cx + dx * 0.8 * r).round(), (cy + dy * 0.8 * r).round());
        out.extend(rect([left, if dy > 0.0 { y } else { 0.0 }, left + light, if dy > 0.0 { h } else { y }], 1.0));
        out.extend(rect([if dx > 0.0 { x } else { 0.0 }, top, if dx > 0.0 { w } else { x }, top + light], 1.0));
        out
    }

    /// Corner-to-corner lines that overshoot the cell slightly along their own slope, so
    /// diagonals in neighbouring cells join.
    fn diagonal(&self, rising: bool, falling: bool) -> Vec<Shape> {
        let (w, h, light) = (self.w, self.h, self.light);
        let (sx, sy) = ((w / h).min(1.0) * 0.5, (h / w).min(1.0) * 0.5);
        let mut out = Vec::new();
        if rising {
            out.push(Shape::line([w + sx, -sy], [-sx, h + sy], light));
        }
        if falling {
            out.push(Shape::line([-sx, -sy], [w + sx, h + sy], light));
        }
        out
    }

    fn separator(&self, separator: Separator) -> Shape {
        use Segment::{Cubic, Line};
        let (w, h) = (self.w, self.h);
        let light = self.light.min(w / 2.0).min(h / 2.0);
        let line = |from, to, end, width| Shape::Path { from, first: Line(to), second: Some(Line(end)), width };
        match separator {
            Separator::Chevron { left, thin } => {
                let (base, tip) = if left { (w, 0.0) } else { (0.0, w) };
                line([base, 0.0], [tip, h / 2.0], [base, h], thin.then_some(light))
            }
            Separator::Round { left, thin } => {
                // Two quarter ellipses meet with the same tangent at the tip.
                let k = 0.552_284_8;
                let inset = if thin { light / 2.0 } else { 0.0 };
                let (base, tip) = if left { (w, inset) } else { (0.0, w - inset) };
                let mid = h / 2.0;
                let x = base + k * (tip - base);
                let dy = k * (mid - inset);
                Shape::Path {
                    from: [base, inset],
                    first: Cubic { control_a: [x, inset], control_b: [tip, mid - dy], to: [tip, mid] },
                    second: Some(Cubic {
                        control_a: [tip, mid + dy],
                        control_b: [x, h - inset],
                        to: [base, h - inset],
                    }),
                    width: thin.then_some(light),
                }
            }
            Separator::Corner { right, upper } => {
                let (base, tip) = if right { (w, 0.0) } else { (0.0, w) };
                line([base, 0.0], [tip, if upper { 0.0 } else { h }], [base, h], None)
            }
            Separator::Slash { rising } => {
                let (start, end) = if rising { (w, 0.0) } else { (0.0, w) };
                Shape::stroke([start, 0.0], Line([end, h]), light)
            }
        }
    }

    /// Block elements: fills with edges at eighths and halves of the cell, rounded to whole
    /// device pixels, and the three shades as translucent fills.
    fn block(&self, glyph: char) -> Vec<Shape> {
        let (w, h) = (self.w, self.h);
        let x = |share: f32| (w * share).round();
        let y = |share: f32| (h * share).round();
        // Lower and left blocks count eighths up from U+2580 and down to U+2590.
        let eighths = |from: u32, to: u32| (to - from) as f32 / 8.0;
        let mut out = Vec::new();
        match glyph {
            '▀' => out.extend(rect([0.0, 0.0, w, y(0.5)], 1.0)),
            '▁'..='▇' => out.extend(rect([0.0, y(1.0 - eighths(0x2580, glyph as u32)), w, h], 1.0)),
            '█' => out.extend(rect([0.0, 0.0, w, h], 1.0)),
            '▉'..='▏' => out.extend(rect([0.0, 0.0, x(eighths(glyph as u32, 0x2590)), h], 1.0)),
            '▐' => out.extend(rect([x(0.5), 0.0, w, h], 1.0)),
            '░' => out.extend(rect([0.0, 0.0, w, h], 0.25)),
            '▒' => out.extend(rect([0.0, 0.0, w, h], 0.5)),
            '▓' => out.extend(rect([0.0, 0.0, w, h], 0.75)),
            '▔' => out.extend(rect([0.0, 0.0, w, y(1.0 / 8.0)], 1.0)),
            '▕' => out.extend(rect([x(7.0 / 8.0), 0.0, w, h], 1.0)),
            quadrant => {
                let bits: u8 = match quadrant {
                    '▖' => 0b0100,
                    '▗' => 0b1000,
                    '▘' => 0b0001,
                    '▙' => 0b1101,
                    '▚' => 0b1001,
                    '▛' => 0b0111,
                    '▜' => 0b1011,
                    '▝' => 0b0010,
                    '▞' => 0b0110,
                    '▟' => 0b1110,
                    _ => 0,
                };
                let (mx, my) = (x(0.5), y(0.5));
                // Upper left, upper right, lower left and lower right.
                let quadrants = [[0.0, 0.0, mx, my], [mx, 0.0, w, my], [0.0, my, mx, h], [mx, my, w, h]];
                for (bit, edges) in quadrants.into_iter().enumerate() {
                    if bits & (1 << bit) != 0 {
                        out.extend(rect(edges, 1.0));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    // `use super::*` would bring GPUI's `test` attribute macro along with it.
    use super::{BOX_LINES, Segment, Shape, Sprite, Weight, separator_bounds};
    use gpui_kit::{point, px, size};

    /// A cell's shapes at two device pixels per point, the scale most screens run at.
    fn shapes(ch: char) -> Vec<Shape> {
        Sprite::lookup(ch).expect("a sprite").shapes(8.0, 16.0, 2.0)
    }

    fn rects(ch: char) -> Vec<[f32; 4]> {
        shapes(ch)
            .into_iter()
            .filter_map(|s| match s {
                Shape::Rect { edges, .. } => Some(edges),
                Shape::Path { .. } => None,
            })
            .collect()
    }

    /// The bounding box of some rectangles.
    fn span(rects: &[[f32; 4]]) -> [f32; 4] {
        [
            rects.iter().map(|r| r[0]).fold(f32::INFINITY, f32::min),
            rects.iter().map(|r| r[1]).fold(f32::INFINITY, f32::min),
            rects.iter().map(|r| r[2]).fold(f32::NEG_INFINITY, f32::max),
            rects.iter().map(|r| r[3]).fold(f32::NEG_INFINITY, f32::max),
        ]
    }

    /// The distinct bands rectangles of a line occupy across `axis` (1 for rows, 0 for columns).
    fn bands(ch: char, axis: usize) -> Vec<[f32; 2]> {
        let mut bands: Vec<[f32; 2]> = rects(ch).into_iter().map(|r| [r[axis], r[axis + 2]]).collect();
        bands.sort_by(|a, b| a.partial_cmp(b).expect("finite edges"));
        bands.dedup();
        bands
    }

    #[test]
    fn every_box_and_block_glyph_has_a_sprite() {
        for ch in '\u{2500}'..='\u{257f}' {
            assert!(Sprite::lookup(ch).is_some(), "{ch:?} is missing");
        }
        for ch in '\u{2580}'..='\u{259f}' {
            assert!(Sprite::lookup(ch).is_some(), "{ch:?} is missing");
        }
        assert_eq!(Sprite::lookup('a'), None);
        assert_eq!(Sprite::lookup('\u{24ff}'), None);
    }

    #[test]
    fn the_table_has_a_row_for_every_box_glyph() {
        assert_eq!(BOX_LINES.len(), 0x80 * 5);
        assert_eq!(
            Sprite::lookup('─'),
            Some(Sprite::Lines([Weight::None, Weight::Light, Weight::None, Weight::Light]))
        );
        assert_eq!(Sprite::lookup('╬'), Some(Sprite::Lines([Weight::Double; 4])));
    }

    #[test]
    fn lines_span_the_cell_and_snap_to_whole_pixels() {
        // 8x16 device-pixel cell at scale 2, so a light line is 2 pixels thick.
        assert_eq!(span(&rects('─')), [0.0, 7.0, 8.0, 9.0]);
        assert_eq!(span(&rects('│')), [3.0, 0.0, 5.0, 16.0]);
        // Both start and end on the cell's edges, so neighbouring cells join without a seam.
        for edges in rects('┼') {
            let [x0, y0, x1, y1] = edges;
            assert!(edges.iter().all(|v| v.fract() == 0.0), "{edges:?}");
            assert!(x0 == 0.0 || x1 == 8.0 || y0 == 0.0 || y1 == 16.0);
        }
    }

    #[test]
    fn heavy_lines_are_twice_a_light_line() {
        assert_eq!(span(&rects('━')), [0.0, 6.0, 8.0, 10.0]);
        assert_eq!(span(&rects('┃')), [2.0, 0.0, 6.0, 16.0]);
    }

    #[test]
    fn double_lines_leave_a_light_gap() {
        // `═`: two 2-pixel lines with a 2-pixel gap, centred across the cell.
        let rows = bands('═', 1);
        assert_eq!(rows, vec![[5.0, 7.0], [9.0, 11.0]]);
        assert_eq!(rows[1][0] - rows[0][1], 2.0);

        let columns = bands('║', 0);
        assert_eq!(columns, vec![[1.0, 3.0], [5.0, 7.0]]);
        assert_eq!(columns[1][0] - columns[0][1], 2.0);
    }

    #[test]
    fn dashes_have_the_counted_number_and_an_even_gap() {
        assert_eq!(rects('┄').len(), 3);
        assert_eq!(rects('┅').len(), 3);
        assert_eq!(rects('┆').len(), 3);
        let four = rects('┈');
        assert_eq!(four.len(), 4);
        for pair in four.windows(2) {
            assert_eq!(pair[1][0] - pair[0][2], 1.0);
        }
        assert_eq!(rects('╌').len(), 2);
        assert_eq!(rects('╎').len(), 2);
        // A dash is never thinner than the line it draws.
        for [_, y0, _, y1] in rects('┄') {
            assert_eq!(y1 - y0, 2.0);
        }
    }

    #[test]
    fn blocks_fill_their_fraction_of_the_cell() {
        assert_eq!(rects('▀'), vec![[0.0, 0.0, 8.0, 8.0]]);
        assert_eq!(rects('▄'), vec![[0.0, 8.0, 8.0, 16.0]]);
        assert_eq!(rects('█'), vec![[0.0, 0.0, 8.0, 16.0]]);
        assert_eq!(rects('▌'), vec![[0.0, 0.0, 4.0, 16.0]]);
        assert_eq!(rects('▐'), vec![[4.0, 0.0, 8.0, 16.0]]);
        assert_eq!(rects('▁'), vec![[0.0, 14.0, 8.0, 16.0]]);
        assert_eq!(rects('▇'), vec![[0.0, 2.0, 8.0, 16.0]]);
        assert_eq!(rects('▉'), vec![[0.0, 0.0, 7.0, 16.0]]);
        assert_eq!(rects('▏'), vec![[0.0, 0.0, 1.0, 16.0]]);
        assert_eq!(rects('▔'), vec![[0.0, 0.0, 8.0, 2.0]]);
        assert_eq!(rects('▕'), vec![[7.0, 0.0, 8.0, 16.0]]);
        // Block edges are whole pixels too, so blocks tile without seams.
        for ch in ['▀', '▄', '█', '▌', '▐', '▁', '▇', '▉', '▏', '▔', '▕'] {
            for edges in rects(ch) {
                assert!(edges.iter().all(|v| v.fract() == 0.0), "{ch:?} {edges:?}");
            }
        }
    }

    #[test]
    fn quadrants_fill_the_quarters_they_name() {
        assert_eq!(rects('▘'), vec![[0.0, 0.0, 4.0, 8.0]]);
        assert_eq!(rects('▝'), vec![[4.0, 0.0, 8.0, 8.0]]);
        assert_eq!(rects('▖'), vec![[0.0, 8.0, 4.0, 16.0]]);
        assert_eq!(rects('▗'), vec![[4.0, 8.0, 8.0, 16.0]]);
        assert_eq!(rects('▚'), vec![[0.0, 0.0, 4.0, 8.0], [4.0, 8.0, 8.0, 16.0]]);
        assert_eq!(rects('▞'), vec![[4.0, 0.0, 8.0, 8.0], [0.0, 8.0, 4.0, 16.0]]);
        assert_eq!(rects('▛').len(), 3);
        assert_eq!(rects('▜').len(), 3);
        assert_eq!(rects('▙').len(), 3);
        assert_eq!(rects('▟').len(), 3);
    }

    #[test]
    fn shades_are_translucent_fills() {
        let alpha = |ch| match shapes(ch)[..] {
            [Shape::Rect { alpha, .. }] => alpha,
            _ => panic!("a single fill"),
        };
        assert_eq!(alpha('░'), 0.25);
        assert_eq!(alpha('▒'), 0.5);
        assert_eq!(alpha('▓'), 0.75);
        assert_eq!(rects('░'), vec![[0.0, 0.0, 8.0, 16.0]]);
    }

    #[test]
    fn diagonals_run_corner_to_corner_and_overshoot() {
        let one = |ch| match shapes(ch)[..] {
            [Shape::Path { from, first: Segment::Cubic { to, .. }, second: None, width: Some(width) }] => {
                (from, to, width)
            }
            ref other => panic!("one curve, got {other:?}"),
        };
        let (from, to, width) = one('╱');
        assert_eq!((from, to, width), ([8.25, -0.5], [-0.25, 16.5], 2.0));
        let (from, to, _) = one('╲');
        assert_eq!((from, to), ([-0.25, -0.5], [8.25, 16.5]));
        assert_eq!(shapes('╳').len(), 2);
    }

    #[test]
    fn rounded_corners_curve_between_the_two_edges() {
        let corner = shapes('╭');
        assert_eq!(corner.len(), 3);
        match corner[0] {
            Shape::Path {
                from,
                first: Segment::Cubic { control_a, control_b, to },
                second: None,
                width: Some(width),
            } => {
                assert_eq!((from, to, width), ([4.0, 12.0], [8.0, 8.0], 2.0));
                assert_eq!((control_a, control_b), ([4.0, 9.0], [5.0, 8.0]));
            }
            ref other => panic!("a curve first, got {other:?}"),
        }
        assert_eq!(corner[1], Shape::Rect { edges: [3.0, 11.0, 5.0, 16.0], alpha: 1.0 });
        assert_eq!(corner[2], Shape::Rect { edges: [7.0, 7.0, 8.0, 9.0], alpha: 1.0 });
        // The other three corners mirror it.
        for ch in ['╮', '╯', '╰'] {
            assert_eq!(shapes(ch).len(), 3);
            assert!(matches!(shapes(ch)[0], Shape::Path { .. }));
        }
    }

    fn separator(ch: char, w: f32, h: f32, scale: f32) -> (Vec<[f32; 2]>, Option<f32>) {
        let sprite = Sprite::lookup(ch).unwrap_or_else(|| panic!("no sprite for U+{:04X}", ch as u32));
        let [Shape::Path { from, first, second, width }] = sprite.shapes(w, h, scale)[..] else {
            panic!("expected one path for {ch:?}");
        };
        let mut points = vec![from];
        for segment in [Some(first), second].into_iter().flatten() {
            match segment {
                Segment::Line(to) => points.push(to),
                Segment::Cubic { control_a, control_b, to } => points.extend([control_a, control_b, to]),
            }
        }
        (points, width)
    }

    const SOLID_EDGES: [(char, bool); 8] = [
        ('\u{e0b0}', false),
        ('\u{e0b2}', true),
        ('\u{e0b4}', false),
        ('\u{e0b6}', true),
        ('\u{e0b8}', false),
        ('\u{e0ba}', true),
        ('\u{e0bc}', false),
        ('\u{e0be}', true),
    ];

    #[test]
    fn solid_separators_close_over_the_full_joining_edge() {
        for (ch, right) in SOLID_EDGES {
            let (points, stroke) = separator(ch, 9.0, 31.0, 1.0);
            let (edge, opposite) = if right { (9.0, 0.0) } else { (0.0, 9.0) };
            assert_eq!(stroke, None);
            assert_eq!(points[0], [edge, 0.0]);
            assert_eq!(points.last(), Some(&[edge, 31.0]));
            let tip_y = match ch {
                '\u{e0b8}' | '\u{e0ba}' => 31.0,
                '\u{e0bc}' | '\u{e0be}' => 0.0,
                _ => 15.5,
            };
            assert!(points.contains(&[opposite, tip_y]), "{ch:?}: {points:?}");
        }
    }

    #[test]
    fn powerline_pairs_are_horizontal_mirrors() {
        for (a, b) in [
            ('\u{e0b0}', '\u{e0b2}'),
            ('\u{e0b1}', '\u{e0b3}'),
            ('\u{e0b4}', '\u{e0b6}'),
            ('\u{e0b5}', '\u{e0b7}'),
            ('\u{e0b8}', '\u{e0ba}'),
            ('\u{e0bc}', '\u{e0be}'),
            ('\u{e0b9}', '\u{e0bb}'),
            ('\u{e0bf}', '\u{e0bd}'),
        ] {
            let (a, a_stroke) = separator(a, 11.0, 23.0, 1.75);
            let (b, b_stroke) = separator(b, 11.0, 23.0, 1.75);
            assert_eq!(a_stroke, b_stroke);
            assert_eq!(a.len(), b.len());
            for ([ax, ay], [bx, by]) in a.into_iter().zip(b) {
                assert!((ax + bx - 11.0).abs() < 1e-5);
                assert_eq!(ay, by);
            }
        }
    }

    #[test]
    fn thin_separators_have_in_cell_paths_and_use_light_weight() {
        for ch in ['\u{e0b1}', '\u{e0b3}', '\u{e0b5}', '\u{e0b7}', '\u{e0b9}', '\u{e0bb}', '\u{e0bd}', '\u{e0bf}'] {
            for scale in [1.0, 1.25, 1.75, 2.0] {
                let (points, stroke) = separator(ch, 7.0, 22.0, scale);
                assert_eq!(stroke, Some(scale.round()));
                assert!(points.iter().all(|[x, y]| (0.0..=7.0).contains(x) && (0.0..=22.0).contains(y)));
                let inset = if matches!(ch, '\u{e0b5}' | '\u{e0b7}') { scale.round() / 2.0 } else { 0.0 };
                assert_eq!(points[0][1], inset);
                assert_eq!(points.last().unwrap()[1], 22.0 - inset);
            }
        }
    }

    #[test]
    fn powerline_joins_share_snapped_background_edges_at_fractional_scales() {
        let cell = size(px(9.0), px(23.0));
        for scale in [1.25, 1.5, 1.75] {
            let device = |p: gpui_kit::Pixels| p.as_f32() * scale;
            for col in 0..8 {
                let origin = point(px(14.0 + 9.0 * col as f32), px(19.0));
                let bounds = separator_bounds(origin, cell, scale);
                let paper_left = separator_bounds(origin - point(cell.width, px(0.0)), cell, scale);
                let paper_right = separator_bounds(origin + point(cell.width, px(0.0)), cell, scale);
                assert!((device(paper_left.right()) - device(bounds.left())).abs() < 1e-5);
                assert!((device(paper_right.left()) - device(bounds.right())).abs() < 1e-5);
                for (ch, right) in SOLID_EDGES {
                    let (points, _) = separator(ch, device(bounds.size.width), device(bounds.size.height), scale);
                    let joining_x = if right { paper_right.left() } else { paper_left.right() };
                    let x = device(bounds.left()) + points[0][0];
                    assert!((x - device(joining_x)).abs() < 1e-5);
                    assert_eq!(points[0][1], 0.0);
                    assert_eq!(points.last().unwrap()[1], device(bounds.size.height));
                    assert!((device(bounds.left()) - device(bounds.left()).round()).abs() < 1e-5);
                    assert!((device(bounds.right()) - device(bounds.right()).round()).abs() < 1e-5);
                }
            }
        }
    }
}
