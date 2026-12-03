#![cfg(target_os = "linux")]

use std::borrow::Cow;

use gpui_kit::{FontRun, FontWeight, PlatformTextSystem, RenderGlyphParams, font, point, px};
use gpui_wgpu::CosmicTextSystem;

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
