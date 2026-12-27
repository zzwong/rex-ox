#![cfg(target_os = "linux")]

use std::{borrow::Cow, sync::Arc};

use gpui_kit::{
    Bounds, DevicePixels, Font, FontFallbacks, FontRun, FontStyle, FontWeight, GlyphId, LineLayout, PlatformTextSystem,
    RenderGlyphParams, Size, TextRun, TextSystem, WindowTextSystem, font, point, px,
};
use gpui_wgpu::CosmicTextSystem;

#[path = "variable_font/glyph_options.rs"]
mod glyph_options;

const CJK_FAMILY: &str = "Noto Sans CJK SC";
const CJK: &[u8] = include_bytes!("fixtures/cjk-weight-test.ttc");
const LATIN: &str = "Static Weight Test";
const REGULAR: &[u8] = include_bytes!("fixtures/static-weight-regular-test.ttf");
const BOLD: &[u8] = include_bytes!("fixtures/static-weight-bold-test.ttf");
const VARIABLE: &[u8] = include_bytes!("fixtures/weight-test.ttf");
const REGULAR_ONLY: &[u8] = include_bytes!("fixtures/regular-only-test.ttf");
const ITALIC: &[u8] = include_bytes!("fixtures/static-italic-test.ttf");
const LISTED_CJK: &[u8] = include_bytes!("fixtures/listed-cjk-test.ttf");
const LISTED_CJK_BOLD: &[u8] = include_bytes!("fixtures/listed-cjk-bold-test.ttf");
const CAPPED_CJK: &[u8] = include_bytes!("fixtures/capped-cjk-test.ttf");

fn layout(system: &CosmicTextSystem, text: &str, font: &Font) -> anyhow::Result<LineLayout> {
    let font_id = system.font_id(font)?;
    Ok(system.layout_line(text, px(32.0), &[FontRun { len: text.len(), font_id }]))
}

fn weighted(family: &str, weight: FontWeight) -> Font {
    Font { weight, ..font(family.to_owned()) }
}

#[derive(Debug, PartialEq)]
struct DrawnGlyph {
    id: GlyphId,
    advance: Size<f32>,
    bounds: Bounds<DevicePixels>,
    alpha: Vec<u8>,
}

fn drawn_glyph(system: &CosmicTextSystem, layout: &LineLayout, index: usize) -> anyhow::Result<DrawnGlyph> {
    let (font_id, glyph) = layout
        .runs
        .iter()
        .find_map(|run| run.glyphs.iter().find(|glyph| glyph.index == index).map(|glyph| (run.font_id, glyph)))
        .expect("missing shaped glyph");
    raster_glyph(system, layout, font_id, glyph.id)
}

fn raster_glyph(
    system: &CosmicTextSystem,
    layout: &LineLayout,
    font_id: gpui_kit::FontId,
    id: GlyphId,
) -> anyhow::Result<DrawnGlyph> {
    let params = RenderGlyphParams {
        font_id,
        glyph_id: id,
        font_size: layout.font_size,
        scale_factor: 1.25,
        subpixel_variant: point(0, 0),
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    };
    let bounds = system.glyph_raster_bounds(&params)?;
    let (_, alpha) = system.rasterize_glyph(&params, bounds)?;
    assert_eq!(alpha.len(), (bounds.size.width.0 * bounds.size.height.0) as usize);
    Ok(DrawnGlyph { id, advance: system.advance(font_id, id)?, bounds, alpha })
}

#[test]
fn bold_keeps_a_regular_only_listed_fallback_ahead_of_a_variable_face() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Lilex");
    system.add_fonts([REGULAR_ONLY, LISTED_CJK, CJK].into_iter().map(Cow::Borrowed).collect())?;
    let expected = layout(&system, "文", &font("Listed CJK Test"))?;
    let expected_glyph = drawn_glyph(&system, &expected, 0)?;
    let primary =
        Font { fallbacks: Some(FontFallbacks::from_fonts(vec!["Listed CJK Test".to_owned()])), ..font("Lilex") };
    let variable = layout(&system, "文", &font(CJK_FAMILY).bold())?;
    let automatic = layout(&system, "文", &font("Lilex").bold())?;
    let variable_glyph = drawn_glyph(&system, &variable, 0)?;
    assert!(drawn_glyph(&system, &automatic, 0)? == variable_glyph);
    assert!(variable_glyph.alpha != expected_glyph.alpha);
    for request in [primary.clone(), primary.bold()] {
        let fallback = layout(&system, "文", &request)?;
        assert_eq!(fallback.runs[0].font_id, expected.runs[0].font_id, "requested {:?}", request.weight);
        assert_eq!(drawn_glyph(&system, &fallback, 0)?, expected_glyph);
    }
    Ok(())
}

#[test]
fn listed_variable_fallback_clamps_bold_to_its_own_axis() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Lilex");
    system.add_fonts([REGULAR_ONLY, CAPPED_CJK, CJK].into_iter().map(Cow::Borrowed).collect())?;
    let family = "Capped CJK Test";
    let listed = Font { fallbacks: Some(FontFallbacks::from_fonts(vec![family.to_owned()])), ..font("Lilex") };
    let mut widths = Vec::new();
    let mut ink = Vec::new();
    for (request, effective) in [(FontWeight::NORMAL, FontWeight::NORMAL), (FontWeight::BOLD, FontWeight(600.0))] {
        let expected = layout(&system, "文", &weighted(family, effective))?;
        let actual = layout(&system, "文", &Font { weight: request, ..listed.clone() })?;
        assert_eq!(actual.runs[0].font_id, expected.runs[0].font_id, "requested {request:?}");
        assert_eq!(actual.width, expected.width);
        let glyph = drawn_glyph(&system, &actual, 0)?;
        assert_eq!(glyph, drawn_glyph(&system, &expected, 0)?);
        widths.push(actual.width);
        ink.push(glyph.alpha.into_iter().map(u64::from).sum::<u64>());
    }
    assert!(widths[1] > widths[0]);
    assert!(ink[1] > ink[0]);
    Ok(())
}

#[test]
fn bold_uses_a_covering_face_in_the_listed_family() -> anyhow::Result<()> {
    for listed_faces in [[LISTED_CJK, LISTED_CJK_BOLD], [LISTED_CJK_BOLD, LISTED_CJK]] {
        let system = CosmicTextSystem::new_without_system_fonts("Lilex");
        system.add_fonts([REGULAR_ONLY, CJK].into_iter().chain(listed_faces).map(Cow::Borrowed).collect())?;
        let family = "Listed CJK Test";
        let listed =
            Font { fallbacks: Some(FontFallbacks::from_fonts(vec![family.to_owned()])), ..font("Lilex") }.bold();
        let automatic = layout(&system, "文", &font("Lilex").bold())?;
        let regular = layout(&system, "文", &font(family))?;
        assert!(drawn_glyph(&system, &automatic, 0)?.alpha != drawn_glyph(&system, &regular, 0)?.alpha);
        for cluster in ["文", "文\u{301}", "m\u{301}"] {
            let expected = layout(&system, cluster, &font(family))?;
            let actual = layout(&system, cluster, &listed)?;
            assert_eq!(actual.runs.len(), 1, "cluster {cluster:?}");
            assert_eq!(actual.runs[0].font_id, expected.runs[0].font_id, "cluster {cluster:?}");
            assert_eq!(actual.width, expected.width, "cluster {cluster:?}");
            assert_eq!(actual.runs[0].glyphs.len(), expected.runs[0].glyphs.len());
            for (actual_glyph, expected_glyph) in actual.runs[0].glyphs.iter().zip(&expected.runs[0].glyphs) {
                assert_ne!(actual_glyph.id, GlyphId(0));
                assert_eq!(
                    raster_glyph(&system, &actual, actual.runs[0].font_id, actual_glyph.id)?,
                    raster_glyph(&system, &expected, expected.runs[0].font_id, expected_glyph.id)?,
                );
            }
        }
    }
    Ok(())
}

#[test]
fn bold_reaches_the_whole_fallback_cluster_when_only_the_mark_is_missing() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Lilex");
    system.add_fonts([REGULAR_ONLY, CJK].into_iter().map(Cow::Borrowed).collect())?;
    let cluster = "m\u{301}";
    let raster = |line: &LineLayout, start: usize| -> anyhow::Result<Vec<_>> {
        line.runs
            .iter()
            .flat_map(|run| {
                run.glyphs
                    .iter()
                    .filter(move |glyph| glyph.index >= start)
                    .map(|glyph| raster_glyph(&system, line, run.font_id, glyph.id))
            })
            .collect()
    };
    let direct_regular = layout(&system, cluster, &font(CJK_FAMILY))?;
    let direct_bold = layout(&system, cluster, &font(CJK_FAMILY).bold())?;
    assert_ne!(direct_regular.width, direct_bold.width);
    let regular = raster(&direct_regular, 0)?;
    let bold = raster(&direct_bold, 0)?;
    assert_eq!(regular.len(), 2);
    assert_eq!(bold.len(), 2);
    assert!(regular.iter().zip(&bold).all(|(regular, bold)| regular.alpha != bold.alpha));
    let normal = layout(&system, cluster, &font("Lilex"))?;
    assert!(raster(&normal, 0)? == regular, "Regular fallback must draw both glyphs at 400");
    let text = format!("m{cluster}");
    for fallbacks in [None, Some(FontFallbacks::from_fonts(vec![CJK_FAMILY.to_owned()]))] {
        let requested = Font { fallbacks, ..font("Lilex") };
        let primary = layout(&system, "m", &requested)?;
        let fallback = layout(&system, &text, &requested.bold())?;
        assert_eq!(fallback.runs[0].font_id, primary.runs[0].font_id);
        assert_eq!(drawn_glyph(&system, &fallback, 0)?, drawn_glyph(&system, &primary, 0)?);
        assert!(raster(&fallback, 1)? == bold, "Bold fallback must draw both glyphs at 700");
        assert!((f32::from(fallback.width - primary.width - direct_bold.width)).abs() < 0.01);
    }
    Ok(())
}

#[test]
fn automatic_cjk_fallback_draws_the_shaped_weight() -> anyhow::Result<()> {
    let text = "文";
    for fonts in [[REGULAR, BOLD, CJK], [CJK, BOLD, REGULAR]] {
        let system = CosmicTextSystem::new_without_system_fonts(LATIN);
        system.add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())?;
        let run = |family, weight| -> anyhow::Result<FontRun> {
            let mut font = font(family);
            font.weight = weight;
            Ok(FontRun { len: text.len(), font_id: system.font_id(&font)? })
        };
        let size = px(32.0);
        let regular = run(LATIN, FontWeight::NORMAL)?;
        let bold = run(LATIN, FontWeight::BOLD)?;
        let compare = |fallback: &LineLayout, index, weight: FontWeight| -> anyhow::Result<DrawnGlyph> {
            let direct = system.layout_line(text, size, &[run(CJK_FAMILY, weight)?]);
            let expected = drawn_glyph(&system, &direct, 0)?;
            let actual = drawn_glyph(&system, fallback, index)?;
            assert_ne!(expected.id, GlyphId(0));
            assert_eq!(actual.id, expected.id, "fallback face at weight {weight:?}");
            assert_eq!(actual.advance, expected.advance, "fallback advance at weight {weight:?}");
            assert_eq!(actual.bounds, expected.bounds, "fallback raster bounds at weight {weight:?}");
            assert!(actual.alpha == expected.alpha, "fallback alpha bytes differ at weight {weight:?}");
            Ok(actual)
        };
        let first = system.layout_line(text, size, std::slice::from_ref(&regular));
        let normal = compare(&first, 0, FontWeight::NORMAL)?;
        let second = system.layout_line(text, size, std::slice::from_ref(&bold));
        let heavy = compare(&second, 0, FontWeight::BOLD)?;
        assert_ne!(first.width, second.width);
        assert_ne!(normal.advance, heavy.advance);
        assert_ne!(normal.alpha, heavy.alpha);

        let third = system.layout_line(text, size, std::slice::from_ref(&regular));
        assert_eq!(compare(&third, 0, FontWeight::NORMAL)?, normal);
        assert_eq!(first.runs[0].font_id, third.runs[0].font_id);
        let mixed = system.layout_line("文文文", size, &[regular, bold, regular]);
        assert_eq!(mixed.runs.len(), 3);
        for (index, weight) in [FontWeight::NORMAL, FontWeight::BOLD, FontWeight::NORMAL].into_iter().enumerate() {
            compare(&mixed, index * text.len(), weight)?;
        }
    }
    Ok(())
}

#[test]
fn listed_cjk_fallback_uses_the_target_not_the_primary_default() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Weight Test");
    system.add_fonts([VARIABLE, REGULAR, BOLD, CJK].into_iter().map(Cow::Borrowed).collect())?;
    let text = "m文";
    for family in ["Weight Test", LATIN] {
        for weight in [FontWeight::NORMAL, FontWeight::BOLD] {
            let primary = weighted(family, weight);
            let listed =
                Font { fallbacks: Some(FontFallbacks::from_fonts(vec![CJK_FAMILY.to_owned()])), ..primary.clone() };
            system.prewarm_fonts(&[system.font_id(&listed)?]);
            let direct = layout(&system, "文", &weighted(CJK_FAMILY, weight))?;
            let fallback = layout(&system, text, &listed)?;
            assert_eq!(fallback.runs.len(), 2);
            assert_eq!(fallback.runs[1].font_id, direct.runs[0].font_id);
            assert_eq!(drawn_glyph(&system, &fallback, 1)?, drawn_glyph(&system, &direct, 0)?);
            assert_eq!(drawn_glyph(&system, &fallback, 0)?, drawn_glyph(&system, &layout(&system, "m", &primary)?, 0)?);
            // Weight Test Regular uses the variable primary's default ID, with no coordinates.
            let automatic = layout(&system, text, &primary)?;
            assert_eq!(drawn_glyph(&system, &automatic, 1)?, drawn_glyph(&system, &direct, 0)?);
        }
    }
    Ok(())
}

#[test]
fn unavailable_primary_weight_keeps_latin_and_separates_ui_layouts() -> anyhow::Result<()> {
    for explicit in [false, true] {
        let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
        system.add_fonts(vec![Cow::Borrowed(REGULAR_ONLY), Cow::Borrowed(CJK)])?;
        let ts = Arc::new(TextSystem::new(system.clone()));
        let window = WindowTextSystem::new(ts.clone());
        let regular = Font {
            fallbacks: explicit.then(|| FontFallbacks::from_fonts(vec![CJK_FAMILY.to_owned()])),
            ..Font::default()
        };
        let bold = regular.clone().bold();
        let physical = ts.resolve_font(&regular);
        let alias = ts.resolve_font(&bold);
        assert_ne!(alias, physical);
        assert_eq!(system.font_weight_and_style(alias)?, (FontWeight::NORMAL, FontStyle::Normal));
        let alias_metrics = system.font_metrics(alias);
        let physical_metrics = system.font_metrics(physical);
        assert_eq!(alias_metrics.bounding_box, physical_metrics.bounding_box);
        assert_eq!(alias_metrics.units_per_em, physical_metrics.units_per_em);
        assert_eq!(system.font_id(&weighted("Lilex", FontWeight(1000.0)))?, system.font_id(&font("Lilex"))?);
        let text = "m文";
        let shape = |font: Font| {
            window.shape_line(text.into(), px(32.0), &[TextRun { len: text.len(), font, ..Default::default() }], None)
        };
        let normal = shape(regular.clone());
        let heavy = shape(bold.clone());
        let repeated = shape(regular.clone());
        assert!(!std::ptr::eq::<LineLayout>(&**normal, &**heavy));
        assert!(std::ptr::eq::<LineLayout>(&**normal, &**repeated));
        let normal_latin = drawn_glyph(&system, &normal, 0)?;
        assert_eq!(heavy.runs[0].font_id, physical);
        assert_eq!(drawn_glyph(&system, &heavy, 0)?, normal_latin);
        let direct_regular = layout(&system, "文", &weighted(CJK_FAMILY, FontWeight::NORMAL))?;
        let direct_bold = layout(&system, "文", &weighted(CJK_FAMILY, FontWeight::BOLD))?;
        let cjk_bold = drawn_glyph(&system, &direct_bold, 0)?;
        assert_eq!(drawn_glyph(&system, &normal, 1)?, drawn_glyph(&system, &direct_regular, 0)?);
        assert_eq!(drawn_glyph(&system, &heavy, 1)?, cjk_bold);

        let mixed = window.shape_line(
            "m文m文".into(),
            px(32.0),
            &[
                TextRun { len: text.len(), font: regular, ..Default::default() },
                TextRun { len: text.len(), font: bold.clone(), ..Default::default() },
            ],
            None,
        );
        assert_eq!(drawn_glyph(&system, &mixed, text.len())?, normal_latin);
        assert_eq!(drawn_glyph(&system, &mixed, text.len() + 1)?, cjk_bold);
        ts.add_fonts(vec![Cow::Borrowed(REGULAR)])?;
        assert_eq!(ts.resolve_font(&bold), alias);
        assert_eq!(shape(bold).runs[1].font_id, heavy.runs[1].font_id);
        assert_eq!(drawn_glyph(&system, &heavy, 1)?, cjk_bold);
    }
    Ok(())
}

#[test]
fn italic_primary_keeps_its_face_and_fallback_keeps_the_sgr_weight() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Static Italic Test");
    system.add_fonts(vec![Cow::Borrowed(ITALIC), Cow::Borrowed(CJK)])?;
    for fallbacks in [None, Some(FontFallbacks::from_fonts(vec![CJK_FAMILY.to_owned()]))] {
        // Italic only is also the expected result of SGR 1+3 with bold rendering off.
        for weight in [FontWeight::NORMAL, FontWeight::BOLD] {
            let italic = Font {
                style: FontStyle::Italic,
                fallbacks: fallbacks.clone(),
                ..weighted("Static Italic Test", weight)
            };
            let composed = layout(&system, "m文", &italic)?;
            let direct = layout(&system, "文", &weighted(CJK_FAMILY, weight))?;
            assert_eq!(composed.runs.len(), 2);
            assert_eq!(
                system.font_weight_and_style(composed.runs[0].font_id)?,
                (FontWeight::NORMAL, FontStyle::Italic)
            );
            assert_eq!(system.font_weight_and_style(composed.runs[1].font_id)?, (weight, FontStyle::Normal));
            assert_eq!(drawn_glyph(&system, &composed, 1)?, drawn_glyph(&system, &direct, 0)?);
        }
    }
    Ok(())
}

#[test]
fn default_grayscale_keeps_partial_coverage_and_native_italic_ink() -> anyhow::Result<()> {
    let family = "Static Italic Test";
    let system = CosmicTextSystem::new_without_system_fonts(family);
    system.add_fonts(vec![Cow::Borrowed(ITALIC)])?;
    let italic = font(family).italic();
    let line = layout(&system, "m", &italic)?;
    let glyph = drawn_glyph(&system, &line, 0)?;
    assert!(glyph.alpha.iter().any(|a| (1..255).contains(a)), "grayscale still smooths slanted edges");
    let requested_both = layout(&system, "m", &italic.bold())?;
    assert_eq!(drawn_glyph(&system, &requested_both, 0)?, glyph);
    Ok(())
}

#[test]
fn static_primary_faces_keep_their_original_ink() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts(LATIN);
    system.add_fonts(vec![Cow::Borrowed(REGULAR), Cow::Borrowed(BOLD)])?;
    let normal = layout(&system, "m", &font(LATIN))?;
    let bold = layout(&system, "m", &font(LATIN).bold())?;
    for (layout, weight, width) in [(&normal, FontWeight::NORMAL, 800.0), (&bold, FontWeight::BOLD, 900.0)] {
        let id = system.font_id(&weighted(LATIN, weight))?;
        assert_eq!(layout.runs[0].font_id, id);
        assert_eq!(system.font_weight_and_style(id)?, (weight, FontStyle::Normal));
        assert_eq!(drawn_glyph(&system, layout, 0)?.advance.width, width);
    }
    assert_ne!(drawn_glyph(&system, &normal, 0)?.alpha, drawn_glyph(&system, &bold, 0)?.alpha);
    Ok(())
}

#[test]
fn variable_weight_reaches_shaping_metrics_and_rasterization() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Weight Test");
    system.add_fonts(vec![Cow::Borrowed(include_bytes!("fixtures/weight-test.ttf"))])?;
    let mut results = Vec::new();
    for weight in [FontWeight::THIN, FontWeight::NORMAL, FontWeight::BLACK, FontWeight(1000.0), FontWeight::NORMAL] {
        let mut font = font("Weight Test");
        font.weight = weight;
        let font_id = system.font_id(&font)?;
        let font_size = px(32.0);
        let glyph_id = system.glyph_for_char(font_id, 'm').unwrap();
        let line = system.layout_line("m", font_size, &[FontRun { len: 1, font_id }]);
        assert_eq!(line.runs[0].font_id, font_id);
        let advance = system.advance(font_id, glyph_id)?.width;
        let width = f32::from(line.width);
        assert!((width - advance * 32.0 / 1000.0).abs() < 0.05, "shape {width}, advance {advance}");
        assert_eq!(system.typographic_bounds(font_id, glyph_id)?.size.width, advance);
        let params = RenderGlyphParams {
            font_id,
            glyph_id,
            font_size,
            subpixel_variant: point(0, 0),
            scale_factor: 1.25,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = system.glyph_raster_bounds(&params)?;
        let (_, pixels) = system.rasterize_glyph(&params, bounds)?;
        let ink = pixels.into_iter().map(u64::from).sum::<u64>();
        results.push((font_id, width, ink));
    }
    assert!(results[..3].windows(2).all(|pair| pair[0].1 < pair[1].1), "shaped widths: {results:?}");
    assert!(results[..3].windows(2).all(|pair| pair[0].2 < pair[1].2), "raster ink: {results:?}");
    assert_eq!(results[2], results[3], "requests above the axis range must reuse its maximum");
    assert_eq!(results[1], results[4], "returning to Regular must reuse its original instance and raster");
    Ok(())
}
