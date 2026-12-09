//! How large each program's mark is drawn in its tile. Marks leave
//! different amounts of empty space inside their artwork, so one glyph box
//! makes some look smaller than others. The table scales the glyph box per
//! program so every mark covers about the same area of its tile.

use rex_core::program::Program;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Variant {
    Mask,
    Colour,
}

/// The glyph box scale for a program's mask and for its colour artwork.
/// They differ because the two drawings rarely share their margins, and the
/// mask must match the artwork it stands in for while that loads or fails.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub mask: f32,
    pub colour: f32,
}

impl Fit {
    pub(crate) const fn scale(self, variant: Variant) -> f32 {
        match variant {
            Variant::Mask => self.mask,
            Variant::Colour => self.colour,
        }
    }
}

const fn row(mask: f32, colour: f32) -> Fit {
    Fit { mask, colour }
}

/// Programs not listed draw at 1.0. `every_mark_is_drawn_inside_the_optical_band`
/// prints the line to add for a new mark.
pub(crate) const fn fit(program: Program) -> Fit {
    use Program::*;

    match program {
        Aider => row(1.40, 1.00),
        // The arch is drawn in thin strokes, so it reads light at the target.
        // It aims for the top of the band to match the solid agent marks.
        Antigravity => row(1.20, 1.35),
        GeminiCli => row(1.20, 1.00),
        Pi => row(0.85, 0.85),
        Uv => row(0.85, 0.85),
        Cmake => row(1.15, 1.15),
        Go => row(1.55, 1.90),
        Jq => row(1.30, 1.00),
        Pipx => row(1.25, 1.00),
        Pnpm => row(0.85, 1.00),
        Tmux => row(0.85, 1.00),
        Maven => row(1.20, 1.00),
        Htop => row(0.85, 0.85),
        Bat => row(1.50, 1.00),
        Tailscale => row(0.85, 1.00),
        Flux => row(1.10, 1.15),
        Fastlane => row(1.00, 1.05),
        Ruff => row(0.85, 0.85),
        PreCommit => row(1.10, 1.25),
        Tilt => row(0.85, 1.00),
        Hf => row(1.00, 1.20),
        Mpv => row(0.95, 1.05),
        Httpie => row(1.00, 0.90),
        Svn => row(1.00, 0.90),
        Elixir => row(1.25, 1.00),
        Kotlin => row(0.85, 0.85),
        Bazel => row(1.00, 1.15),
        Asciinema => row(1.25, 1.25),
        Tsc => row(0.85, 0.85),
        Php => row(1.30, 1.30),
        Python => row(0.95, 1.10),
        Fzf => row(1.25, 1.00),
        Emacs => row(0.90, 1.00),
        Lua => row(1.55, 0.85),
        Playwright => row(1.15, 1.30),
        Docker => row(1.15, 1.00),
        Swift => row(0.85, 1.00),
        Nuxt => row(1.25, 1.45),
        Typst => row(1.25, 1.00),
        Brew => row(1.20, 1.00),
        Julia => row(1.00, 1.10),
        Airflow => row(0.85, 0.85),
        Babel => row(1.15, 1.00),
        Vault => row(1.15, 1.00),
        Kafka => row(1.20, 1.00),
        Swc => row(1.45, 1.00),
        Podman => row(0.95, 1.05),
        Jj => row(1.00, 0.85),
        Mastra => row(1.15, 1.00),
        Kilo => row(0.85, 0.85),
        Biome => row(1.20, 1.20),
        D2 => row(0.95, 1.05),
        PrimeAgent => row(1.30, 1.00),
        But => row(0.85, 0.85),
        Coder => row(1.25, 1.00),
        Vercel => row(1.25, 1.00),
        Skaffold => row(0.85, 1.00),
        Packer => row(1.20, 1.00),
        E2b => row(0.90, 1.00),
        Omnigent => row(1.00, 1.15),
        Kak => row(0.85, 1.20),
        Hunk => row(0.85, 1.00),
        Mariadb => row(1.50, 1.00),
        Puppet => row(1.15, 1.00),
        Cloudflare => row(1.45, 1.00),
        Waypoint => row(1.30, 1.00),
        Azure => row(1.00, 1.10),
        Buck2 => row(1.20, 1.20),
        Kiro => row(1.00, 0.85),
        Boundary => row(0.95, 1.00),
        Nextflow => row(0.85, 1.00),
        Dotnet => row(1.45, 1.00),
        Stripe => row(0.95, 0.85),
        Netlify => row(1.15, 1.00),
        Buildkite => row(1.15, 1.00),
        Vtcode => row(1.20, 1.00),
        Heroku => row(0.90, 1.05),
        Junie => row(0.95, 1.25),
        Modal => row(1.25, 1.00),
        Mongosh => row(1.25, 1.00),
        Autohand => row(1.20, 1.00),
        Depot => row(0.85, 1.00),
        Oxide => row(1.00, 0.85),
        VitePlus => row(1.15, 1.20),
        Omp => row(1.00, 0.85),
        Adb => row(1.20, 1.00),
        _ => row(1.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use gpui_kit::AssetSource as _;

    use super::*;
    use crate::{
        icons::{AppIcons, IconName},
        marks::{
            artwork, spec,
            tile_paint::{ASPECT, GLYPH, SHELL_GLYPH},
        },
    };

    /// Edge of the square the measure draws into, the largest artwork bucket.
    const SIDE: u32 = 96;

    /// What a mark looks like in its glyph box, in fractions of the box.
    #[derive(Clone, Copy, Debug)]
    struct Measure {
        w: f32,
        h: f32,
        /// The square root of the convex hull's area: the size the eye reads.
        /// A bounding box overstates circles and triangles, and ink
        /// coverage understates outlines and open shapes.
        side: f32,
        centre: (f32, f32),
    }

    fn measure(tree: &usvg::Tree) -> Measure {
        // Soft antialiased edges below about 12% alpha don't read as ink.
        const INK: u8 = 31;
        let pixels = artwork::raster(tree, SIDE).expect("artwork renders");
        let alpha = |x: u32, y: u32| pixels[((y * SIDE + x) * 4 + 3) as usize];
        let mut corners = Vec::new();
        let (mut left, mut top, mut right, mut bottom) = (SIDE, SIDE, 0, 0);
        for y in 0..SIDE {
            let Some(l) = (0..SIDE).find(|&x| alpha(x, y) >= INK) else { continue };
            let r = (0..SIDE).rfind(|&x| alpha(x, y) >= INK).unwrap() + 1;
            (left, right, top, bottom) = (left.min(l), right.max(r), top.min(y), y + 1);
            corners.extend([(l, y), (l, y + 1), (r, y), (r, y + 1)].map(|(x, y)| (x as i64, y as i64)));
        }
        assert!(!corners.is_empty(), "artwork has no visible ink");
        let side = SIDE as f32;
        Measure {
            w: (right - left) as f32 / side,
            h: (bottom - top) as f32 / side,
            side: (hull_area(corners) as f32 / 2.0).sqrt() / side,
            centre: ((left + right) as f32 / 2.0 / side - 0.5, (top + bottom) as f32 / 2.0 / side - 0.5),
        }
    }

    /// Twice the area of the points' convex hull (monotone chain).
    fn hull_area(mut points: Vec<(i64, i64)>) -> i64 {
        points.sort_unstable();
        points.dedup();
        let cross = |o: (i64, i64), a: (i64, i64), b: (i64, i64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
        let mut hull: Vec<(i64, i64)> = Vec::new();
        for pass in [points.clone(), points.into_iter().rev().collect()] {
            let start = hull.len();
            for p in pass {
                while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0 {
                    hull.pop();
                }
                hull.push(p);
            }
            hull.pop();
        }
        (0..hull.len())
            .map(|i| {
                let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum::<i64>()
            .abs()
    }

    /// Every drawing a program's tile can show. Lua has no mask, so its tile
    /// draws the Terminal icon at the mask's scale instead.
    fn drawings(p: Program) -> Vec<(Variant, Measure)> {
        let mask = match &spec(p).mask {
            Some(mask) => Cow::Borrowed(mask.bytes),
            None => AppIcons.load(&IconName::Terminal.path()).unwrap().expect("Terminal icon"),
        };
        let colour = spec(p).colour.as_ref().map(|art| (Variant::Colour, Cow::Borrowed(art.bytes), p == Program::Lua));
        [(Variant::Mask, mask, false)]
            .into_iter()
            .chain(colour)
            .map(|(variant, bytes, png)| {
                let tree = artwork::parse(&bytes, png).unwrap_or_else(|| panic!("{} {variant:?} parses", p.key()));
                (variant, measure(&tree))
            })
            .collect()
    }

    /// The hull side the table aims for: the median of every mask and colour
    /// artwork when the table was filled. It stays fixed so that new marks
    /// don't move the ones already sized.
    const TARGET: f32 = 0.84;
    /// How far a drawn mark's hull side may be from `TARGET`, as a fraction of it.
    const BAND: f32 = 0.12;
    /// How far a program's mask and colour artwork may differ, as a fraction.
    /// Each scale is rounded to a whole step, which can leave a drawing up to
    /// 3% from where the measure puts it, so two drawings can land 6% apart.
    const TWINS: f32 = 0.06;
    const MIN_SCALE: f32 = 0.80;
    /// The tile limits below keep a mark inside its tile. This cap only stops
    /// a broken measure from blowing a mark up; wide wordmarks with a margin,
    /// such as Go's colour artwork, need more than 1.6.
    const MAX_SCALE: f32 = 2.0;
    const STEP: f32 = 0.05;
    /// The largest a scaled mark may be drawn, as fractions of its tile's
    /// width and height. Wide wordmarks may grow sideways because a tile is
    /// wider than tall; the height matches the room shell symbols take.
    const MAX_WIDTH: f32 = 0.74;
    const MAX_HEIGHT: f32 = SHELL_GLYPH;

    fn fits_tile(m: Measure, scale: f32) -> bool {
        let box_side = GLYPH * scale;
        m.w * box_side <= MAX_WIDTH * ASPECT + 1e-4 && m.h * box_side <= MAX_HEIGHT + 1e-4
    }

    /// The scale that brings `m` to the target, in whole steps, within the
    /// scale limits and the tile.
    fn suggest(m: Measure) -> f32 {
        let mut scale = ((TARGET / m.side / STEP).round() * STEP).clamp(MIN_SCALE, MAX_SCALE);
        while scale > 1.0 && !fits_tile(m, scale) {
            scale -= STEP;
        }
        (scale * 100.0).round() / 100.0
    }

    /// The table line that aims every drawing of `p` at the target.
    fn suggested_row(p: Program, drawings: &[(Variant, Measure)]) -> String {
        let scale = |variant| drawings.iter().find(|(v, _)| *v == variant).map_or(1.0, |&(_, m)| suggest(m));
        format!("{p:?} => row({:.2}, {:.2}),", scale(Variant::Mask), scale(Variant::Colour))
    }

    fn in_band(m: Measure, scale: f32) -> bool {
        (m.side * scale / TARGET - 1.0).abs() <= BAND
    }

    /// Outside the band is allowed only where no permitted step brings the mark closer.
    fn at_limit(m: Measure, scale: f32) -> bool {
        let short = m.side * scale < TARGET;
        if short { scale >= MAX_SCALE - 1e-4 || !fits_tile(m, scale + STEP) } else { scale <= MIN_SCALE + 1e-4 }
    }

    fn report(what: &str, failures: &[String], rows: &[String]) {
        assert!(
            failures.is_empty(),
            "{} drawings {what}:\n{}\n\nSuggested lines for `fit`:\n{}",
            failures.len(),
            failures.join("\n"),
            rows.join("\n")
        );
    }

    #[::core::prelude::v1::test]
    fn every_mark_is_drawn_inside_the_optical_band() {
        let (mut failures, mut rows) = (Vec::new(), Vec::new());
        for p in Program::ALL {
            let fit = fit(p);
            let drawings = drawings(p);
            let mut wrong = false;
            for variant in [Variant::Mask, Variant::Colour] {
                let scale = fit.scale(variant);
                assert!(
                    ((scale / STEP).round() * STEP - scale).abs() < 1e-4,
                    "{} {variant:?}: {scale} is not a whole number of {STEP} steps",
                    p.key()
                );
                let Some(&(_, m)) = drawings.iter().find(|(v, _)| *v == variant) else {
                    assert_eq!(scale, 1.0, "{} has no {variant:?} drawing to scale", p.key());
                    continue;
                };
                assert!((MIN_SCALE..=MAX_SCALE).contains(&scale), "{} {variant:?}: {scale} is out of range", p.key());
                assert!(fits_tile(m, scale), "{} {variant:?} at {scale} is too large for its tile", p.key());
                if in_band(m, scale) || at_limit(m, scale) {
                    continue;
                }
                wrong = true;
                failures.push(format!(
                    "{} {variant:?}: hull side {:.3} at scale {scale} draws {:.3}",
                    p.key(),
                    m.side,
                    m.side * scale
                ));
            }
            if wrong {
                rows.push(suggested_row(p, &drawings));
            }
        }
        report(&format!("are outside {TARGET} ± {}%", BAND * 100.0), &failures, &rows);
    }

    /// A tile shows the mask while its colour artwork loads, if the artwork
    /// fails, and when colour tiles are off, so the two must look the same size.
    #[::core::prelude::v1::test]
    fn each_programs_mask_and_artwork_look_the_same_size() {
        let (mut failures, mut rows) = (Vec::new(), Vec::new());
        for p in Program::ALL {
            let drawings = drawings(p);
            let [(_, mask), (_, colour)] = drawings[..] else { continue };
            let fit = fit(p);
            let (a, b) = (mask.side * fit.mask, colour.side * fit.colour);
            if (a / b - 1.0).abs() > TWINS {
                failures.push(format!("{}: mask draws {a:.3}, colour artwork {b:.3}", p.key()));
                rows.push(suggested_row(p, &drawings));
            }
        }
        report(&format!("differ by more than {}%", TWINS * 100.0), &failures, &rows);
    }

    #[::core::prelude::v1::test]
    fn every_mark_is_centred_in_its_box() {
        let off: Vec<_> = Program::ALL
            .into_iter()
            .flat_map(|p| drawings(p).into_iter().map(move |(variant, m)| (p, variant, m)))
            .filter(|(_, _, m)| m.centre.0.abs() > 0.04 || m.centre.1.abs() > 0.04)
            .map(|(p, variant, m)| format!("{} {variant:?}: ({:+.3}, {:+.3})", p.key(), m.centre.0, m.centre.1))
            .collect();
        assert!(off.is_empty(), "artwork off centre by more than 4% of its box; fix its viewBox:\n{}", off.join("\n"));
    }

    #[::core::prelude::v1::test]
    fn hull_of_a_square_and_a_triangle() {
        assert_eq!(hull_area(vec![(0, 0), (4, 0), (4, 4), (0, 4), (2, 2), (1, 3)]), 32);
        assert_eq!(hull_area(vec![(0, 0), (4, 0), (0, 4), (1, 1)]), 16);
    }

    #[::core::prelude::v1::test]
    #[ignore = "prints the measure of every mark"]
    fn print_measures() {
        for p in Program::ALL {
            for (variant, m) in drawings(p) {
                println!(
                    "{}\t{variant:?}\t{:.3}\t{:.3}\t{:.3}\t{:+.3}\t{:+.3}",
                    p.key(),
                    m.w,
                    m.h,
                    m.side,
                    m.centre.0,
                    m.centre.1
                );
            }
        }
    }
}
