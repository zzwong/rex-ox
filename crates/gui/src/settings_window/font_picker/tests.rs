use std::{rc::Rc, sync::Arc};

use gpui_kit::{NoopTextSystem, TextSystem, WindowTextSystem, px};

use super::{preview_cell_offset, preview_metrics, preview_spans};
use crate::{
    settings::{CharacterSpacingUnit, FONT_SIZES, Settings},
    stage::{FONT_FAMILY, Metrics, set_span},
    theme::Theme,
};

#[test]
fn font_preview_positions_follow_terminal_spacing_and_row_pitch() {
    use CharacterSpacingUnit::{Percent, Pixels};

    let ts = WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem))));
    let mut settings = Settings { font_size: Some(16.0), ..Settings::default() };
    let mut cache = None;
    let theme = Theme::kiln();
    for (pixels, percent, px_width, pct_width) in [(0, 0, 10.0, 10.0), (2, 10, 12.0, 11.0), (-1, -5, 9.0, 9.0)] {
        settings.character_spacing_px = pixels;
        settings.character_spacing_pct = percent;
        for (unit, expected_width) in [(Pixels, px_width), (Percent, pct_width), (Pixels, px_width)] {
            settings.character_spacing_unit = unit;
            let preview = preview_metrics(&mut cache, &ts, &settings);
            let stage = Metrics::measure(&ts, FONT_FAMILY, 16.0, &settings);
            assert_eq!(stage.cell_w, px(expected_width));
            assert_eq!((settings.character_spacing_px, settings.character_spacing_pct), (pixels, percent));
            for (row, span) in preview_spans(&theme) {
                let origin = preview_cell_offset(&preview, span.col, row);
                assert_eq!(origin.y, stage.line_h * f32::from(row));
                let line = set_span(&span, &preview, span.look.color(), &ts);
                assert_eq!(line.width(), stage.cell_w * f32::from(span.cells));
                let glyphs = || line.runs.iter().flat_map(|run| &run.glyphs);
                assert_eq!(glyphs().count(), usize::from(span.cells));
                for (cell, glyph) in glyphs().enumerate() {
                    assert_eq!(origin.x + glyph.position.x, stage.cell_w * (f32::from(span.col) + cell as f32));
                }
            }
        }
    }

    let before = preview_cell_offset(cache.as_ref().unwrap(), 7, 2);
    settings.line_height_pct = 20;
    let preview = preview_metrics(&mut cache, &ts, &settings);
    let after = preview_cell_offset(&preview, 7, 2);
    let stage = Metrics::measure(&ts, FONT_FAMILY, 16.0, &settings);
    assert_eq!(after.x, before.x);
    assert!(after.y > before.y);
    assert_eq!(after.y, stage.line_h * 2.0);
}

#[test]
fn preview_and_terminal_share_glyph_options_without_changing_the_grid() {
    use gpui_kit::PlatformTextSystem;
    use gpui_wgpu::CosmicTextSystem;

    use crate::settings::{FontStyle, RenderBoldItalic};

    let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Lilex"));
    let bytes: &[u8] = include_bytes!("../../../tests/fixtures/regular-only-test.ttf");
    system.add_fonts(vec![std::borrow::Cow::Borrowed(bytes)]).unwrap();
    let ts = WindowTextSystem::new(Arc::new(TextSystem::new(system)));
    let mut cache = None;
    let mut span = preview_spans(&Theme::kiln()).find(|(_, s)| s.look.bold && s.look.italic).unwrap().1;
    span.text = "mm".into();
    span.cells = 2;
    span.starts = vec![0, 1];
    let base = Settings { font_family: Some("Lilex".into()), ..Default::default() };
    let grid = preview_metrics(&mut cache, &ts, &base);
    let mut draw = |settings: &Settings| {
        let m = preview_metrics(&mut cache, &ts, settings);
        assert_eq!((m.line_h, m.cell_w), (grid.line_h, grid.cell_w));
        let line = set_span(&span, &m, span.look.color(), &ts);
        assert_eq!(line.width(), grid.cell_w * 2.);
        assert_eq!(line.runs[0].glyphs[1].position.x, grid.cell_w);
        line.runs[0].font_id
    };
    let plain = draw(&base);
    assert_eq!(ts.resolve_font(&grid.font), plain);
    let enabled = Settings { synthesize: true, ..base.clone() };
    let both = draw(&enabled);
    let bold = draw(&Settings { render_bold_italic: RenderBoldItalic::BoldOnly, ..enabled.clone() });
    let italic = draw(&Settings { render_bold_italic: RenderBoldItalic::ItalicOnly, ..enabled.clone() });
    assert_eq!(std::collections::HashSet::from([plain, both, bold, italic]).len(), 4);
    assert_eq!(draw(&Settings { render_bold_italic: RenderBoldItalic::Neither, ..enabled.clone() }), plain);
    assert_eq!(draw(&Settings { bold_weight: Some(700), ..enabled.clone() }), italic);
    assert_eq!(draw(&Settings { font_style: FontStyle::BoldItalic, ..enabled.clone() }), plain);
    assert_ne!(draw(&Settings { smoothing: false, ..enabled.clone() }), both);
    assert_eq!(draw(&base), plain);
}

#[test]
fn font_preview_preserves_sample_cells_and_ligature_spans() {
    let spans: Vec<_> = preview_spans(&Theme::kiln()).collect();
    // At 680 px the sample has room for 32 default-width cells at the 18 pt preview cap.
    for (row, span) in &spans {
        assert!(span.col + span.cells <= 32, "sample row {row} clips {:?}", span.text);
    }
    let find = |text| &spans.iter().find(|(_, s)| s.text == text).unwrap().1;
    let branch = find("⎇");
    assert_eq!((branch.col, branch.cells), (6, 1));
    assert_eq!(find("main").col, 8);
    assert_eq!(find("&&").cells, 2);
    assert_eq!(find("->").cells, 2);
    let complete = find("complete!");
    let elapsed = find("(1.24");
    assert_eq!(elapsed.col, complete.col + complete.cells + 1);
    assert!(complete.look.bold && elapsed.look.italic);
    let styles: Vec<_> =
        spans.iter().filter(|(row, _)| *row == 3).map(|(_, span)| (span.look.bold, span.look.italic)).collect();
    assert_eq!(styles, [(false, false), (true, false), (false, true), (true, true), (true, true)]);
}

#[test]
fn font_preview_caches_by_effective_size_and_invalidates_on_fallback_changes() {
    let ts = TextSystem::new(Arc::new(NoopTextSystem));
    let mut cache = None;
    let mut settings = Settings { font_size: Some(*FONT_SIZES.start()), ..Settings::default() };
    let small = preview_metrics(&mut cache, &ts, &settings);
    assert_eq!(small.size, px(10.0));
    settings.font_size = Some(10.0);
    assert!(Rc::ptr_eq(&small, &preview_metrics(&mut cache, &ts, &settings)));

    settings.font_size = Some(*FONT_SIZES.end());
    let large = preview_metrics(&mut cache, &ts, &settings);
    assert_eq!(large.size, px(18.0));
    settings.font_fallbacks.push("Example Fallback".into());
    let updated = preview_metrics(&mut cache, &ts, &settings);
    assert!(!Rc::ptr_eq(&large, &updated));
    assert_eq!(updated.fallbacks, settings.font_fallbacks);
    settings.bold_weight = Some(650);
    let changed = preview_metrics(&mut cache, &ts, &settings);
    assert_eq!(changed.bold_weight, Some(650));
    assert_eq!(updated.font, changed.font);
    for scale in [1., 1.25, 1.5, 2.] {
        assert_eq!(updated.device_cell(scale), changed.device_cell(scale));
    }
    assert_eq!(preview_cell_offset(&updated, 17, 4), preview_cell_offset(&changed, 17, 4));
}
