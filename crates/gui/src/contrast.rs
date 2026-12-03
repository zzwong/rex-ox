//! Judging and adjusting terminal text against the color behind it, on plain
//! `0xRRGGBB` values so the rules can be tested without a window.

/// WCAG relative luminance of an `0xRRGGBB` color.
pub fn luminance(c: u32) -> f32 {
    let channel = |shift: u32| {
        let v = ((c >> shift) & 0xff) as f32 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG contrast ratio between two colors, from 1 (identical) to 21.
pub fn ratio(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// `t` of the way from `a` to `b`, channel by channel.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let from = ((a >> shift) & 0xff) as f32;
        let to = ((b >> shift) & 0xff) as f32;
        (from + (to - from) * t).round().clamp(0.0, 255.0) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Only text the user can't read is changed; dim text such as shell
/// autosuggestions keeps its look.
pub const MIN_RATIO: f32 = 1.6;

/// `fg` if it can be read on `bg`, else the nearest legible step toward
/// whichever of white and black reads best there.
pub fn readable(fg: u32, bg: u32) -> u32 {
    if ratio(fg, bg) >= MIN_RATIO {
        return fg;
    }
    let target = if ratio(0xffffff, bg) >= ratio(0x000000, bg) { 0xffffff } else { 0x000000 };
    for step in 1..=10 {
        let c = mix(fg, target, step as f32 / 10.0);
        if ratio(c, bg) >= MIN_RATIO {
            return c;
        }
    }
    target
}

/// The palette entry closest to `fg`, so text takes the theme's own colors.
pub fn nearest(fg: u32, palette: &[u32]) -> u32 {
    let distance = |c: u32| {
        let dr = ((fg >> 16) & 0xff) as i32 - ((c >> 16) & 0xff) as i32;
        let dg = ((fg >> 8) & 0xff) as i32 - ((c >> 8) & 0xff) as i32;
        let db = (fg & 0xff) as i32 - (c & 0xff) as i32;
        dr * dr + dg * dg + db * db
    };
    palette.iter().copied().min_by_key(|&c| distance(c)).unwrap_or(fg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn ratio_of_black_and_white_is_21() {
        assert!((ratio(0x000000, 0xffffff) - 21.0).abs() < 0.01);
        assert_eq!(ratio(0x1e1e1e, 0x1e1e1e), 1.0);
    }

    #[::core::prelude::v1::test]
    fn readable_leaves_legible_text_alone() {
        assert_eq!(readable(0x808080, 0x1e1e1e), 0x808080);
    }

    #[::core::prelude::v1::test]
    fn readable_lifts_text_that_matches_its_background() {
        let lifted = readable(0x202020, 0x1e1e1e);
        assert!(ratio(lifted, 0x1e1e1e) >= MIN_RATIO);
        assert!(luminance(lifted) > luminance(0x202020));
    }

    #[::core::prelude::v1::test]
    fn nearest_picks_the_closest_palette_color() {
        let palette = [0x000000, 0x808080, 0xffffff];
        assert_eq!(nearest(0x7a7a7a, &palette), 0x808080);
        assert_eq!(nearest(0x101010, &palette), 0x000000);
        assert_eq!(nearest(0xf0f0f0, &palette), 0xffffff);
        assert_eq!(nearest(0x123456, &[]), 0x123456);
    }
}
