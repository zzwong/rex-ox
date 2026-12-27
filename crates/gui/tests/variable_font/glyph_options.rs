use std::collections::HashSet;

use gpui_kit::GlyphOptions;

use super::*;

const BOLD_ONLY: GlyphOptions =
    GlyphOptions { bold_from: Some(FontWeight::NORMAL), slant_if_upright: false, aliased: false };
const BOTH: GlyphOptions = GlyphOptions { slant_if_upright: true, ..BOLD_ONLY };

#[test]
fn option_changes_isolate_layout_bounds_and_ink_without_moving_glyphs() -> anyhow::Result<()> {
    let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
    system.add_fonts(vec![Cow::Borrowed(REGULAR_ONLY)])?;
    let ts = WindowTextSystem::new(Arc::new(TextSystem::new(system.clone())));
    let run = TextRun { len: 2, font: font("Lilex").bold().italic(), ..Default::default() };
    let runs = &[run];
    let shape = |options| ts.shape_line_with_options("mm".into(), px(32.), runs, None, options);
    let ui = ts.shape_line("mm".into(), px(32.), runs, None);
    let mut ids = HashSet::new();
    for synthesis in [GlyphOptions::default(), BOLD_ONLY, GlyphOptions { bold_from: None, ..BOTH }, BOTH] {
        let smooth = shape(synthesis);
        let sharp = shape(GlyphOptions { aliased: true, ..synthesis });
        for line in [&smooth, &sharp] {
            assert_eq!((line.width, line.ascent, line.descent), (ui.width, ui.ascent, ui.descent));
            assert_eq!(line.runs.len(), 1);
            let id = line.runs[0].font_id;
            assert!(ids.insert(id), "different masks must not share an atlas key");
            assert_eq!(system.font_weight_and_style(id)?, (FontWeight::NORMAL, FontStyle::Normal));
            for (glyph, original) in line.runs[0].glyphs.iter().zip(&ui.runs[0].glyphs) {
                assert_eq!((glyph.id, glyph.position), (original.id, original.position));
                assert_eq!(system.advance(id, glyph.id)?, system.advance(ui.runs[0].font_id, original.id)?);
            }
        }
        assert!(std::ptr::eq::<LineLayout>(&**smooth, &**shape(synthesis)));
        assert!(!std::ptr::eq::<LineLayout>(&**smooth, &**sharp));
        for scale_factor in [1., 1.25, 2.] {
            let params = |font_id, subpixel_rendering| RenderGlyphParams {
                font_id,
                glyph_id: ui.runs[0].glyphs[0].id,
                font_size: ui.font_size,
                scale_factor,
                subpixel_variant: point(1, 0),
                is_emoji: false,
                subpixel_rendering,
                dilation: 0,
            };
            let gray = params(smooth.runs[0].font_id, false);
            let binary = params(sharp.runs[0].font_id, false);
            let lcd = params(sharp.runs[0].font_id, true);
            let bounds = system.glyph_raster_bounds(&gray)?;
            assert_eq!(system.glyph_raster_bounds(&binary)?, bounds);
            assert_eq!(system.glyph_raster_bounds(&lcd)?, bounds);
            let (size, mask) = system.rasterize_glyph(&binary, bounds)?;
            let (_, alpha) = system.rasterize_glyph(&gray, bounds)?;
            assert_eq!(size, bounds.size);
            assert_eq!(alpha.len(), (size.width.0 * size.height.0) as usize);
            assert!(alpha.iter().any(|a| (1..255).contains(a)));
            assert!(mask.contains(&255));
            assert_eq!(mask, alpha.iter().map(|&a| if a < 128 { 0 } else { 255 }).collect::<Vec<u8>>());
            assert_eq!(system.rasterize_glyph(&lcd, bounds)?.1, mask.iter().flat_map(|&a| [a; 4]).collect::<Vec<_>>());
            assert_eq!(system.rasterize_glyph(&gray, bounds)?.1, alpha, "reraster without a pending image");
            let smooth_lcd = params(smooth.runs[0].font_id, true);
            let lcd_bounds = system.glyph_raster_bounds(&smooth_lcd)?;
            let (size, bytes) = system.rasterize_glyph(&smooth_lcd, lcd_bounds)?;
            assert_eq!(size, lcd_bounds.size);
            assert_eq!(bytes.len(), 4 * (size.width.0 * size.height.0) as usize);
        }
    }
    let plain = drawn_glyph(&system, &ui, 0)?;
    let bold = drawn_glyph(&system, &shape(BOLD_ONLY), 0)?;
    let italic = drawn_glyph(&system, &shape(GlyphOptions { bold_from: None, ..BOTH }), 0)?;
    let ink = |g: &DrawnGlyph| g.alpha.iter().map(|&a| u64::from(a)).sum::<u64>();
    assert!(bold.bounds.size.width > plain.bounds.size.width && ink(&bold) > ink(&plain));
    let mut rows = italic.alpha.chunks_exact(italic.bounds.size.width.0 as usize);
    let edge = |row: &[u8]| row.iter().position(|&a| a >= 128).unwrap();
    assert!(edge(rows.next().unwrap()) > edge(rows.next_back().unwrap()));
    let again = ts.shape_line("mm".into(), px(32.), runs, None);
    assert!(std::ptr::eq::<LineLayout>(&**ui, &**again));
    assert_eq!(drawn_glyph(&system, &again, 0)?, plain);
    Ok(())
}

#[test]
fn synthesis_preserves_native_ink_including_partial_weight_increases() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts(LATIN);
    let semibold: &[u8] = include_bytes!("../fixtures/static-weight-semibold-test.ttf");
    system.add_fonts([REGULAR, semibold, VARIABLE, ITALIC, CAPPED_CJK].into_iter().map(Cow::Borrowed).collect())?;
    for (requested, options) in [
        (font(LATIN).bold(), BOLD_ONLY),
        (font("Weight Test").bold(), BOLD_ONLY),
        (font("Capped CJK Test").bold(), BOLD_ONLY),
        (font("Static Italic Test").italic(), GlyphOptions { bold_from: None, ..BOTH }),
    ] {
        let direct = layout(&system, "m", &requested)?;
        let font_id = system.font_with_options(system.font_id(&requested)?, options);
        let actual = system.layout_line("m", px(32.), &[FontRun { len: 1, font_id }]);
        assert_eq!(direct.runs[0].font_id, actual.runs[0].font_id);
        assert_eq!(drawn_glyph(&system, &direct, 0)?, drawn_glyph(&system, &actual, 0)?);
    }
    let native = system.font_id(&font("Static Italic Test").bold().italic())?;
    let shape = |options| {
        system.layout_line("m", px(32.), &[FontRun { len: 1, font_id: system.font_with_options(native, options) }])
    };
    assert_ne!(shape(BOTH).runs[0].font_id, shape(GlyphOptions::default()).runs[0].font_id);
    assert_eq!(shape(BOTH).runs[0].font_id, shape(BOLD_ONLY).runs[0].font_id);
    Ok(())
}

#[test]
fn native_italic_and_upright_fallback_need_different_synthesis() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Static Italic Test");
    system.add_fonts([ITALIC, CJK].into_iter().map(Cow::Borrowed).collect())?;
    for fallbacks in [None, Some(FontFallbacks::from_fonts(vec![CJK_FAMILY.to_owned()]))] {
        let requested = Font { fallbacks, ..font("Static Italic Test").bold().italic() };
        let text = "m文";
        let native = layout(&system, text, &requested)?;
        let shape = |options| -> anyhow::Result<_> {
            let font_id = system.font_with_options(system.font_id(&requested)?, options);
            Ok(system.layout_line(text, px(32.), &[FontRun { len: text.len(), font_id }]))
        };
        let both = shape(BOTH)?;
        assert_eq!(both.width, native.width);
        assert_eq!(both.runs[0].font_id, shape(BOLD_ONLY)?.runs[0].font_id);
        assert_eq!(both.runs[1].font_id, shape(GlyphOptions { bold_from: None, ..BOTH })?.runs[1].font_id);
        for index in [0, 1] {
            let original = drawn_glyph(&system, &native, index)?;
            let changed = drawn_glyph(&system, &both, index)?;
            assert_eq!(changed.advance, original.advance);
            assert!(changed.bounds.size.width > original.bounds.size.width);
        }
    }
    Ok(())
}

#[test]
fn fallback_resolves_ink_per_face_and_per_source_run() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Lilex");
    system.add_fonts(
        [REGULAR_ONLY, LISTED_CJK, LISTED_CJK_BOLD, CAPPED_CJK, CJK].into_iter().map(Cow::Borrowed).collect(),
    )?;
    for family in [None, Some("Capped CJK Test"), Some("Listed CJK Test")] {
        let request = Font {
            fallbacks: family.map(|name| FontFallbacks::from_fonts(vec![name.to_owned()])),
            ..font("Lilex").bold()
        };
        let original = system.font_id(&request)?;
        let variant = system.font_with_options(original, BOLD_ONLY);
        let len = "m文".len();
        let line = system.layout_line(
            "m文m文",
            px(32.),
            &[FontRun { len, font_id: variant }, FontRun { len, font_id: original }],
        );
        assert_ne!(drawn_glyph(&system, &line, 0)?.alpha, drawn_glyph(&system, &line, len)?.alpha);
        let fallback = drawn_glyph(&system, &line, 1)?;
        let native = drawn_glyph(&system, &line, len + 1)?;
        assert_eq!(fallback.advance, native.advance);
        if family == Some("Listed CJK Test") {
            // This family's bold face lacks 文. Keep the covering regular face ahead of automatic CJK.
            assert!(fallback.bounds.size.width > native.bounds.size.width);
        } else {
            assert_eq!(fallback, native);
            let direct = layout(&system, "文", &font(family.unwrap_or(CJK_FAMILY)).bold())?;
            assert_eq!(fallback, drawn_glyph(&system, &direct, 0)?);
        }
    }
    Ok(())
}
