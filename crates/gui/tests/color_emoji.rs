#![cfg(target_os = "linux")]

use std::{borrow::Cow, sync::Arc};

use gpui_kit::{
    AppContext, Context, DevicePixels, FontFallbacks, FontId, FontRun, GlyphId, IntoElement, PlatformTextSystem,
    Render, RenderGlyphParams, ScaledPixels, ShapedGlyph, Styled, TestAppContext, TestDispatcher, Window, canvas, font,
    point, px, size,
};
use gpui_wgpu::CosmicTextSystem;

const LATIN: &[u8] = include_bytes!("fixtures/weight-test.ttf");
const TEXT: &[u8] = include_bytes!("fixtures/lab-text.ttf");
const COLOR: &[u8] = include_bytes!("fixtures/lab-colrv1.ttf");
const SYMBOLS: &[u8] = include_bytes!("fixtures/lab-symbols.ttf");
const ALTERNATE: &[u8] = include_bytes!("fixtures/lab-color-alt.ttf");
const REJECTED: &[u8] = include_bytes!("fixtures/lab-color-rejected.ttf");
const LEGACY: &[u8] = include_bytes!("fixtures/lab-color-legacy.ttf");
const BITMAP: &[u8] = include_bytes!("fixtures/lab-color-bitmap.ttf");
const CFF: &[u8] = include_bytes!("fixtures/lab-cff.otf");
const CFF_COLOR: &[u8] = include_bytes!("fixtures/lab-cff-color.otf");

fn system(faces: &[&'static [u8]]) -> CosmicTextSystem {
    let ts = CosmicTextSystem::new_without_system_fonts("Weight Test");
    ts.add_fonts(faces.iter().copied().map(Cow::Borrowed).collect()).unwrap();
    ts
}

fn shape(ts: &CosmicTextSystem, id: FontId, text: &str) -> (FontId, ShapedGlyph) {
    let line = ts.layout_line(text, px(40.0), &[FontRun { len: text.len(), font_id: id }]);
    assert_eq!(line.runs.len(), 1);
    let run = &line.runs[0];
    assert_eq!(run.glyphs.len(), 1);
    (run.font_id, run.glyphs[0].clone())
}

fn terminal(ts: &CosmicTextSystem, families: &[&str]) -> FontId {
    let mut terminal = font("Weight Test");
    terminal.fallbacks = Some(FontFallbacks::from_fonts(families.iter().map(|family| (*family).into()).collect()));
    ts.font_id(&terminal).unwrap()
}

fn render(
    ts: &CosmicTextSystem,
    face: FontId,
    glyph: &ShapedGlyph,
    scale_factor: f32,
) -> (gpui_kit::Bounds<gpui_kit::DevicePixels>, Vec<u8>) {
    render_at(ts, face, glyph, 40., scale_factor)
}

fn render_at(
    ts: &CosmicTextSystem,
    face: FontId,
    glyph: &ShapedGlyph,
    size: f32,
    scale_factor: f32,
) -> (gpui_kit::Bounds<gpui_kit::DevicePixels>, Vec<u8>) {
    let params = RenderGlyphParams {
        font_id: face,
        glyph_id: glyph.id,
        font_size: px(size),
        scale_factor,
        subpixel_variant: point(0, 0),
        is_emoji: glyph.is_emoji,
        subpixel_rendering: false,
        dilation: 0,
    };
    let bounds = ts.glyph_raster_bounds(&params).unwrap();
    let (size, bytes) = ts.rasterize_glyph(&params, bounds).expect("nonempty drawable glyph");
    assert_eq!(size, bounds.size);
    let count = size.width.0 as usize * size.height.0 as usize;
    assert_eq!(bytes.len(), if glyph.is_emoji { 4 * count } else { count });
    (bounds, bytes)
}

#[test]
fn automatic_fallback_rasterizes_the_colrv1_paint() -> anyhow::Result<()> {
    let ts = system(&[LATIN, COLOR]);
    let id = ts.font_id(&font("Weight Test"))?;
    let (face, glyph) = shape(&ts, id, "🙂");
    assert_ne!(face, id);
    assert!(ts.glyph_for_char(face, 'm').is_none());
    assert_eq!(ts.glyph_for_char(face, '🙂'), Some(glyph.id));
    assert_eq!(glyph.id.0, 3, "a real glyph can use the old variation-selector sentinel");
    assert!(glyph.is_emoji);
    for scale_factor in [1.0, 1.25] {
        let params = RenderGlyphParams {
            font_id: face,
            glyph_id: glyph.id,
            font_size: px(40.),
            scale_factor,
            subpixel_variant: point(0, 0),
            is_emoji: true,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = ts.glyph_raster_bounds(&params)?;
        let (w, h) = (i32::from(bounds.size.width) as usize, i32::from(bounds.size.height) as usize);
        assert!(w > 0 && h > 0, "empty color bounds: {bounds:?}");
        let (size, pixels) = ts.rasterize_glyph(&params, bounds)?;
        assert_eq!(size, bounds.size);
        assert_eq!(pixels.len(), w * h * 4);
        let pixel = |x, y| &pixels[4 * (y * w + x)..][..4];
        assert_eq!(pixel(3, h - 4), [0, 0, 255, 255]);
        assert_eq!(pixel(w - 4, 3), [255, 0, 0, 255]);
        assert_eq!(pixel(3, 3), [0, 0, 0, 0]);
        assert_eq!(ts.glyph_raster_bounds(&params)?, bounds);
        assert_eq!(ts.rasterize_glyph(&params, bounds)?.1, pixels);
    }
    Ok(())
}

#[test]
fn terminal_fallback_accepts_color_without_relaxing_the_primary() -> anyhow::Result<()> {
    let ts = system(&[LATIN, SYMBOLS, COLOR]);
    assert!(ts.font_id(&font("Noto Color Emoji")).is_err());
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (face, glyph) = shape(&ts, id, "🙂");
    assert!(glyph.is_emoji, "the monochrome face took the emoji");
    assert!(ts.glyph_for_char(face, 'm').is_none());
    let (symbol, glyph) = shape(&ts, id, "★");
    assert_ne!(symbol, face);
    assert!(!glyph.is_emoji);
    assert_eq!(ts.glyph_for_char(symbol, '★'), Some(glyph.id));
    assert!(ts.font_id(&font("Noto Color Emoji")).is_err(), "fallback cache does not admit a primary");
    Ok(())
}

#[test]
fn presentation_and_user_order_preserve_text_and_whole_sequences() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (color, _) = shape(&ts, id, "🙂");
    let (symbol, _) = shape(&ts, id, "★");
    for text in ["❤", "❤︎"] {
        let (face, glyph) = shape(&ts, id, text);
        assert_ne!(face, color, "{text:?}");
        assert!(!glyph.is_emoji, "{text:?}");
    }
    let (digit_font, digit) = shape(&ts, id, "1");
    assert!(!digit.is_emoji);
    assert!(!render(&ts, digit_font, &digit, 1.).1.is_empty());
    for text in ["❤️", "👩‍🚀", "🇺🇸", "👩🏻", "1️⃣"] {
        let (face, glyph) = shape(&ts, id, text);
        assert_eq!(face, color, "{text:?}");
        assert!(glyph.is_emoji, "{text:?}");
        assert_eq!(glyph.index, 0);
    }
    let text = "★🙂🇺🇸★";
    let line = ts.layout_line(text, px(40.), &[FontRun { len: text.len(), font_id: id }]);
    let indices: Vec<_> = line.runs.iter().flat_map(|run| run.glyphs.iter().map(|g| (g.index, g.is_emoji))).collect();
    assert_eq!(indices, [(0, false), (3, true), (7, true), (15, false)]);
    let prefer_symbol = terminal(&ts, &["Symbola", "Noto Color Emoji"]);
    let (face, glyph) = shape(&ts, prefer_symbol, "🙂");
    assert_eq!(face, symbol);
    assert!(!glyph.is_emoji);
}

#[test]
fn selects_the_drawable_database_face_and_only_classifies_color_glyphs() {
    let ts = system(&[LATIN, REJECTED, ALTERNATE, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (face, glyph) = shape(&ts, id, "🙂");
    assert!(glyph.is_emoji);
    assert!(ts.glyph_for_char(face, '🚀').is_some(), "the first same-family face cannot draw 🙂");
    assert_eq!(glyph.id.0, 3);
    assert!(!render(&ts, face, &glyph, 1.).1.is_empty());

    let ts = system(&[LATIN, ALTERNATE]);
    let id = ts.font_id(&font("Weight Test")).unwrap();
    let (face, glyph) = shape(&ts, id, "★");
    assert!(!glyph.is_emoji, "the alternate PostScript name is not a blanket classification");
    assert!(!render(&ts, face, &glyph, 1.).1.is_empty());
    let (same, glyph) = shape(&ts, id, "🙂");
    assert_eq!(face, same);
    assert!(glyph.is_emoji);
}

#[test]
fn glyph_options_split_monochrome_ink_from_color_on_the_same_face() {
    let ts = system(&[LATIN, ALTERNATE]);
    let regular = ts.font_id(&font("Weight Test")).unwrap();
    let (face, emoji) = shape(&ts, regular, "🙂");
    assert_eq!(shape(&ts, regular, "★").0, face);
    let options = gpui_kit::GlyphOptions { aliased: true, slant_if_upright: true, ..Default::default() };
    let font_id = ts.font_with_options(regular, options);
    let text = "★🙂★";
    let line = ts.layout_line(text, px(40.), &[FontRun { len: text.len(), font_id }]);
    assert_eq!(line.runs.len(), 3);
    assert_eq!(line.runs[0].font_id, line.runs[2].font_id);
    assert_ne!(line.runs[0].font_id, face);
    let color = &line.runs[1];
    assert_eq!(color.font_id, face);
    assert!(color.glyphs[0].is_emoji);
    for scale in [1., 1.5] {
        assert_eq!(render(&ts, face, &emoji, scale), render(&ts, face, &color.glyphs[0], scale));
    }
}

#[test]
fn retries_automatic_fallback_when_the_first_color_face_has_no_usable_glyph() {
    let ts = system(&[LATIN, REJECTED, SYMBOLS]);
    let id = ts.font_id(&font("Weight Test")).unwrap();
    let (face, glyph) = shape(&ts, id, "🙂");
    assert_ne!(id, face, "show the available symbol rather than the primary face's missing glyph");
    assert!(ts.glyph_for_char(face, '★').is_some());
    assert!(!glyph.is_emoji);
    assert!(!render(&ts, face, &glyph, 1.).1.is_empty());
}

#[test]
fn rejects_the_entire_foreground_and_over_budget_paints() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (symbol, _) = shape(&ts, id, "★");
    for text in ["🧪", "🧱", "🧪", "🧱"] {
        let (face, glyph) = shape(&ts, id, text);
        assert_eq!(face, symbol);
        assert!(!glyph.is_emoji);
        assert!(render(&ts, face, &glyph, 1.25).1.iter().any(|&a| a > 0));
    }
}

#[test]
fn paints_color_when_the_same_layout_crosses_the_device_tile_budget() {
    struct Flag(FontId, GlyphId);

    impl Render for Flag {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Flag(face, glyph) = *self;
            canvas(
                |_, _, _| {},
                move |_, _, window, _| window.paint_emoji(point(px(40.), px(160.)), face, glyph, px(200.)).unwrap(),
            )
            .size_full()
        }
    }

    let ts = Arc::new(system(&[LATIN, COLOR, SYMBOLS]));
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let text = "🇺🇸";
    let line = ts.layout_line(text, px(200.), &[FontRun { len: text.len(), font_id: id }]);
    let run = &line.runs[0];
    let glyph = &run.glyphs[0];
    assert!(glyph.is_emoji);
    let mut cx = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, ts);
    let handle = cx.add_window(|_, _| Flag(run.font_id, glyph.id));
    for (scale, texture_side) in [(1., 160), (1.25, 200), (2., 320), (5., 800), (8., 1024)] {
        cx.simulate_window_scale_factor_change(handle.into(), scale);
        cx.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let [sprite] = window.painted_polychrome_sprites() else {
                panic!("expected one flag sprite at scale {scale}");
            };
            assert_eq!(sprite.tile.bounds.size, size(DevicePixels(texture_side), DevicePixels(texture_side)));
            assert_eq!(sprite.bounds.size, size(ScaledPixels(160. * scale), ScaledPixels(160. * scale)));
            assert_eq!(
                sprite.bounds.origin,
                point(ScaledPixels(20. * scale), ScaledPixels(160. * scale - (140. * scale).round())),
            );
        })
        .unwrap();
    }
}

#[test]
fn tiny_scale_fallback_keeps_color_ink() {
    let ts = system(&[LATIN, COLOR]);
    let id = terminal(&ts, &["Noto Color Emoji"]);
    let (face, glyph) = shape(&ts, id, "🇺🇸");
    let (_, bytes) = render_at(&ts, face, &glyph, 200., 1. / 4000.);
    assert!(bytes.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
}

#[test]
fn ordinary_cff_ink_is_unchanged_by_color_tables() {
    let raster = |data| {
        let ts = system(&[data]);
        let id = ts.font_id(&font("Lab CFF")).unwrap();
        let gid = ts.glyph_for_char(id, 'm').unwrap();
        let (face, glyph) = shape(&ts, id, "m");
        assert_eq!((face, glyph.id, glyph.is_emoji), (id, gid, false));
        let mut params = RenderGlyphParams {
            font_id: id,
            glyph_id: gid,
            font_size: px(16.),
            scale_factor: 1.25,
            subpixel_variant: point(1, 0),
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let rasters = [false, true].map(|subpixel| {
            params.subpixel_rendering = subpixel;
            let bounds = ts.glyph_raster_bounds(&params).unwrap();
            let (_, bytes) = ts.rasterize_glyph(&params, bounds).unwrap();
            assert!(bytes.iter().any(|&a| a > 0));
            (bounds, bytes)
        });
        if data == CFF_COLOR {
            params.glyph_id = ts.glyph_for_char(id, 'A').unwrap();
            params.is_emoji = true;
            assert!(ts.glyph_raster_bounds(&params).is_err(), "CFF color paint stays unsupported");
        }
        rasters
    };
    assert_eq!(raster(CFF), raster(CFF_COLOR));
}

#[test]
fn ink_retry_accepts_an_ordinary_outline_in_a_cff_color_face() {
    let ts = system(&[TEXT, REJECTED, CFF_COLOR]);
    let mut primary = font("Lab Text");
    primary.fallbacks = Some(FontFallbacks::from_fonts(vec!["Noto Color Emoji".into(), "Lab CFF".into()]));
    let id = ts.font_id(&primary).unwrap();
    let (face, glyph) = shape(&ts, id, "❤");
    assert_eq!(ts.glyph_for_char(face, 'A'), Some(GlyphId(2)), "retry did not select Lab CFF");
    assert_eq!(ts.glyph_for_char(face, '❤'), Some(glyph.id));
    assert!(!glyph.is_emoji);
    assert!(render(&ts, face, &glyph, 1.).1.iter().any(|&a| a > 0));
}

#[test]
fn text_presentation_retries_automatic_fallback_for_empty_outlines() {
    for faces in [&[TEXT, REJECTED, SYMBOLS][..], &[TEXT, REJECTED][..]] {
        let ts = system(faces);
        let id = ts.font_id(&font("Lab Text")).unwrap();
        for text in ["☕︎", "❤"] {
            let (face, glyph) = shape(&ts, id, text);
            assert!(!glyph.is_emoji);
            if faces.len() == 3 {
                assert_eq!(ts.glyph_for_char(face, text.chars().next().unwrap()), Some(glyph.id));
                assert!(ts.glyph_for_char(face, '★').is_some());
            } else {
                assert_eq!(face, id);
                assert_eq!(glyph.id.0, 0);
            }
            assert!(render(&ts, face, &glyph, 1.).1.iter().any(|&a| a > 0));
        }
    }
}

#[test]
fn exact_face_uses_non_default_variation_mapping() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (color, variation) = shape(&ts, id, "❤️");
    assert!(variation.is_emoji);
    let nominal = ts.glyph_for_char(color, '❤').unwrap();
    assert_eq!(nominal.0, 2);
    assert_eq!(variation.id.0, 3);
    let (_, text) = shape(&ts, id, "❤");
    assert!(!text.is_emoji);
}

#[test]
fn stray_joiner_does_not_promote_text_to_emoji() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (symbol, _) = shape(&ts, id, "©");
    let (face, glyph) = shape(&ts, id, "©\u{200d}");
    assert_eq!(face, symbol);
    assert!(!glyph.is_emoji);
    assert!(shape(&ts, id, "👩‍🚀").1.is_emoji);
}

#[test]
fn rejects_oversized_legacy_outline_before_layout_and_paint() {
    rejects_oversized_color(LEGACY);
}

#[test]
fn rejects_oversized_legacy_strike_before_layout_and_paint() {
    rejects_oversized_color(BITMAP);
}

fn rejects_oversized_color(font_data: &'static [u8]) {
    let ts = system(&[LATIN, font_data, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (color, supported) = shape(&ts, id, "🙂");
    assert!(supported.is_emoji);
    assert!(!render(&ts, color, &supported, 1.).1.is_empty());
    let (face, glyph) = shape(&ts, id, "🚀");
    assert_ne!(face, color);
    assert!(!glyph.is_emoji);
    let params = RenderGlyphParams {
        font_id: color,
        glyph_id: ts.glyph_for_char(color, '🚀').unwrap(),
        font_size: px(40.),
        scale_factor: 1.,
        subpixel_variant: point(0, 0),
        is_emoji: true,
        subpixel_rendering: false,
        dilation: 0,
    };
    assert!(ts.glyph_raster_bounds(&params).is_err());
}

#[test]
fn gradients_and_composites_use_linear_light() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    let (face, glyph) = shape(&ts, id, "👩");
    let (bounds, bytes) = render(&ts, face, &glyph, 1.25);
    let i = 4 * (bounds.size.width.0 as usize + 4);
    let pixel = &bytes[i..][..4];
    for (&got, expected) in pixel.iter().zip([147_u8, 0, 219, 198]) {
        assert!(got.abs_diff(expected) <= 1, "{pixel:?}");
    }
    let (face, glyph) = shape(&ts, id, "🐱");
    let (_, bytes) = render(&ts, face, &glyph, 1.25);
    for (&got, expected) in bytes[..4].iter().zip([188_u8, 0, 188, 255]) {
        assert!(got.abs_diff(expected) <= 1, "{:?}", &bytes[..4]);
    }
}

#[test]
fn paints_gradient_and_nested_clip_composite_with_straight_alpha() {
    let ts = system(&[LATIN, COLOR, SYMBOLS]);
    let id = terminal(&ts, &["Noto Color Emoji", "Symbola"]);
    for (scale, side) in [(1., 32), (1.25, 40)] {
        let (face, glyph) = shape(&ts, id, "🚀");
        let (bounds, rgba) = render(&ts, face, &glyph, scale);
        assert_eq!((bounds.size.width.0, bounds.size.height.0), (side, side));
        let center_row = side as usize * 7 / 10;
        let sample = |x: usize| &rgba[4 * (center_row * side as usize + x)..][..4];
        assert_eq!(sample(side as usize / 5), [0, 0, 255, 255]);
        let middle = sample(side as usize / 2);
        assert!(middle[0] > 25 && middle[2] > 25 && middle[3] == 255, "{middle:?}");
        assert_eq!(sample(side as usize - 1), [255, 0, 0, 255]);
        assert_eq!(render(&ts, face, &glyph, scale), (bounds, rgba));

        let (face, glyph) = shape(&ts, id, "👩");
        let (bounds, rgba) = render(&ts, face, &glyph, scale);
        // Reflect repeats the first stop after two 200-unit segments. The
        // second stop has half alpha, and interpolates in premultiplied color.
        let row = &rgba[4 * bounds.size.width.0 as usize..];
        let near = &row[4..8];
        let repeat = &row[4 * (side as usize / 2 + 1)..][..4];
        assert_eq!(near, repeat);
        assert!(near[2] > near[0] && near[3] < 255);

        let (face, glyph) = shape(&ts, id, "🌕");
        let (bounds, bytes) = render(&ts, face, &glyph, scale);
        assert_eq!((bounds.origin.x.0, bounds.origin.y.0), if scale == 1. { (4, -16) } else { (5, -20) });
        let row = &bytes[4 * (bounds.size.height.0 / 2 * bounds.size.width.0) as usize..];
        let sample = |x: usize| &row[4 * x..][..4];
        assert_eq!(sample(0), [0, 0, 0, 0], "SrcIn removes the backdrop outside the source");
        assert_eq!(sample(7), [255, 0, 0, 64], "multiply the CPAL and paint alpha exactly once");
        let edge = if scale == 1. { sample(3) } else { sample(bounds.size.width.0 as usize - 1) };
        assert_eq!(&edge[..3], [255, 0, 0]);
        if scale == 1.25 {
            assert_eq!(edge[3], 32);
        } else {
            assert!((1..64).contains(&edge[3]), "{edge:?}");
        }
        // Compositing atlas BGRA as straight color over black and white must
        // preserve full blue and scale only its contribution, even at an edge.
        for p in [sample(7), edge] {
            let blend = |background: u16| {
                let a = u16::from(p[3]);
                [p[2], p[1], p[0]].map(|src| (u16::from(src) * a + background * (255 - a) + 127) / 255)
            };
            assert_eq!(blend(0), [0, 0, u16::from(p[3])]);
            assert_eq!(blend(255), [255 - u16::from(p[3]), 255 - u16::from(p[3]), 255]);
        }
        assert_eq!(render(&ts, face, &glyph, scale), (bounds, bytes));
    }
}
