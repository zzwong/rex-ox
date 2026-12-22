use std::sync::Arc;

use super::*;
use crate::icons::AppIcons;

fn coverage(layer: Layer, ink: u32, scale: f32) -> (usize, usize, Vec<u8>) {
    let svg = AppIcons.load(&layer.path(ink)).unwrap().unwrap();
    let renderer = SvgRenderer::new(Arc::new(AppIcons));
    let parsed = renderer.parse_svg(&svg).unwrap();
    let [width, height] = [WIDTH, HEIGHT].map(|side| (side * scale).round() as i32);
    let image = renderer.render_parsed(&parsed, SvgSize::ExactSize(size(width.into(), height.into()))).unwrap();
    let alpha = image.as_bytes(0).unwrap().as_chunks::<4>().0.iter().map(|pixel| pixel[3]).collect();
    (width as usize, height as usize, alpha)
}

#[::core::prelude::v1::test]
fn relief_keeps_the_chosen_strengths() {
    for (window, text, shadow, highlight) in [
        (0xebe2d5, 0x29231a, 0.29, 1.0),
        (0x0f0d0a, 0xece4d6, 0.90, 0.29),
        (0x3a0b12, 0xf6dfd9, 0.71, 0.29),
        (0xdfe6ee, 0x1f2a37, 0.29, 1.0),
    ] {
        let relief = Relief::on(window, text);
        assert!((relief.shadow - shadow).abs() < 0.03, "{window:06x}: {relief:?}");
        assert!((relief.highlight - highlight).abs() < 0.03, "{window:06x}: {relief:?}");
    }
}

#[::core::prelude::v1::test]
fn the_lift_brightens_every_window_and_keeps_its_hue() {
    for gray in 0..=0xfe {
        let window = gray << 16 | gray << 8 | gray;
        for text in [0x000000, 0xffffff] {
            let relief = Relief::on(window, text);
            assert!(luminance(relief.lift_to) > luminance(window), "{window:06x}: {relief:?}");
            assert!((0.0..=1.0).contains(&relief.lift) && relief.shadow <= 0.9 && relief.highlight <= 1.0);
        }
    }
    let lifted = |window, text| {
        let relief = Relief::on(window, text);
        crate::contrast::mix(window, relief.lift_to, relief.lift)
    };
    // The chosen tones for a near-black, a deep red and two light windows.
    for (window, text, chosen) in [
        (0x0f0d0a, 0xece4d6, 0x29241c),
        (0x3a0b12, 0xf6dfd9, 0x571a24),
        (0xebe2d5, 0x29231a, 0xf3ecdf),
        (0xdfe6ee, 0x1f2a37, 0xebf0f6),
    ] {
        let got = lifted(window, text);
        for shift in [16, 8, 0] {
            let of = |c: u32| ((c >> shift) & 0xff) as i32;
            assert!((of(got) - of(chosen)).abs() <= 8, "{window:06x}: {got:06x} is not {chosen:06x}");
        }
    }
}

#[::core::prelude::v1::test]
fn masks_undo_the_curve_the_renderer_applies() {
    for ink in [0x000000, 0x9a4060, 0xc0c0c0, 0xffffff] {
        let level = brightness(ink);
        let table = ink_table(level);
        assert_eq!((table[0], table.len()), (0.0, 33));
        for (step, value) in table.iter().enumerate() {
            let even = step as f32 / 32.0;
            assert!((drawn(*value, level) - even).abs() < 0.002, "{ink:06x} at {even}");
        }
    }
    // The table reaches the mask, so one point of the body's ramp comes out the same in any tint.
    let shown = |ink| {
        let (width, _, alpha) = coverage(Layer::Body, ink, 1.0);
        drawn(f32::from(alpha[(16 + 60) + (16 + 100) * width]) / 255.0, brightness(ink))
    };
    let (dark, light) = (shown(0x000000), shown(0xffffff));
    assert!((dark - light).abs() < 0.01 && (0.3..0.6).contains(&dark), "{dark} and {light}");
}

#[::core::prelude::v1::test]
fn every_mask_fades_out_inside_its_square() {
    for scale in [1.0, 2.5] {
        for layer in Layer::ALL {
            let (width, height, alpha) = coverage(layer, 0x000000, scale);
            let edge = (0..width)
                .flat_map(|x| [x, x + (height - 1) * width])
                .chain((0..height).flat_map(|y| [y * width, y * width + width - 1]));
            assert_eq!(edge.map(|at| alpha[at]).max(), Some(0), "{layer:?} at {scale}");
            assert!(alpha.iter().any(|&a| a > 40), "{layer:?} at {scale} is empty");
        }
    }
}

#[::core::prelude::v1::test]
fn soft_layers_stay_on_their_side_of_the_outline() {
    let at = |layer, x: usize, y: usize| {
        let (width, _, alpha) = coverage(layer, 0xffffff, 1.0);
        alpha[(y + 16) * width + x + 16]
    };
    let (chest, eye, below) = ((90, 110), (100, 60), (70, 143));
    // Nothing soft lies under the body, so a translucent window shows through it evenly.
    assert_eq!(at(Layer::Glow, chest.0, chest.1), 0);
    assert_eq!(at(Layer::Shade, chest.0, chest.1), 0);
    assert!(at(Layer::Shade, below.0, below.1) > 60);
    assert_eq!(at(Layer::Body, below.0, below.1), 0);
    assert_eq!((at(Layer::Flat, chest.0, chest.1), at(Layer::Flat, eye.0, eye.1)), (255, 0));
}

#[::core::prelude::v1::test]
fn only_known_masks_load() {
    assert!(load("empty/robot-glow-100.svg").is_some());
    for path in
        ["empty/robot-glow.svg", "empty/robot-other-100.svg", "empty/robot-glow-x.svg", "settings/tile-halo.svg"]
    {
        assert!(load(path).is_none(), "{path}");
    }
}

#[::core::prelude::v1::test]
fn high_contrast_draws_one_flat_figure_in_the_faint_color() {
    assert_eq!(layers(0x0f0d0a, 0xe9e1d3, 0x5c5448, true), [(Layer::Flat, 0x5c5448, 1.0)]);
    let soft = layers(0x0f0d0a, 0xe9e1d3, 0x5c5448, false);
    assert_eq!(
        soft.iter().map(|layer| layer.0).collect::<Vec<_>>(),
        [Layer::Glow, Layer::Body, Layer::Shade, Layer::Light]
    );
}
