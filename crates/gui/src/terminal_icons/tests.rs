use std::{borrow::Cow, sync::Arc};

use gpui_kit::{
    Bounds, Font, FontFallbacks, FontId, FontRun, GlyphId, LineLayout, PlatformTextSystem, TextSystem, font, point, px,
    size,
};
use gpui_wgpu::CosmicTextSystem;

use super::{FONT, GridInk, eligible, fit, install};
use crate::{
    settings::Settings,
    stage::Metrics,
    term::{Look, RowPaint, Span},
};

const PRIMARY: &str = "Lab Icon Primary";
const FIRST: &str = "Lab Icon First";
const SECOND: &str = "Lab Icon Second";
const REGULAR: &[u8] = include_bytes!("../../tests/fixtures/lab-icon-primary.ttf");
const USER_FIRST: &[u8] = include_bytes!("../../tests/fixtures/lab-icon-first.ttf");
const USER_SECOND: &[u8] = include_bytes!("../../tests/fixtures/lab-icon-second.ttf");
const EMOJI: &[u8] = include_bytes!("../../tests/fixtures/lab-colrv1.ttf");
const FOLDER: char = '\u{f07b}';
const OPEN_FOLDER: char = '\u{f07c}';

fn system(extra: &[&'static [u8]]) -> Arc<CosmicTextSystem> {
    let ts = Arc::new(CosmicTextSystem::new_without_system_fonts(PRIMARY));
    ts.add_fonts([REGULAR, EMOJI].into_iter().chain(extra.iter().copied()).map(Cow::Borrowed).collect()).unwrap();
    ts
}

fn shape(ts: &CosmicTextSystem, text: &str, font: &Font) -> LineLayout {
    let font_id = ts.font_id(font).unwrap();
    ts.layout_line(text, px(18.0), &[FontRun { len: text.len(), font_id }])
}

fn one(ts: &CosmicTextSystem, ch: char, font: &Font) -> (FontId, GlyphId, bool) {
    let layout = shape(ts, ch.encode_utf8(&mut [0; 4]), font);
    let run = &layout.runs[0];
    let glyph = &run.glyphs[0];
    (run.font_id, glyph.id, glyph.is_emoji)
}

#[test]
fn fills_missing_icons_lazily_without_installing_a_family() {
    let ts = system(&[]);
    let names = ts.all_font_names();
    let font = font(PRIMARY);
    assert_eq!(one(&ts, FOLDER, &font).1, GlyphId(0));
    install(&*ts);
    assert!(ts.missing_glyph_font().is_none());
    assert_eq!(one(&ts, 'm', &font).0, ts.font_id(&font).unwrap());
    assert!(ts.missing_glyph_font().is_none());
    let (selected, glyph, emoji) = one(&ts, FOLDER, &font);
    assert_eq!(Some(selected), ts.missing_glyph_font());
    assert_ne!(glyph, GlyphId(0));
    assert!(!emoji);
    assert_eq!(ts.all_font_names(), names);
    for ch in ['\u{efcf}', '\u{f0002}'] {
        assert_eq!(one(&ts, ch, &font).0, selected);
    }
}

#[test]
fn primary_and_ordered_user_fallbacks_win() {
    let ts = system(&[USER_FIRST, USER_SECOND]);
    install(&*ts);
    let mut primary = font(PRIMARY);
    for (first, second) in [(FIRST, SECOND), (SECOND, FIRST)] {
        primary.fallbacks = Some(FontFallbacks::from_fonts(vec![first.to_owned(), second.to_owned()]));
        assert_eq!(one(&ts, FOLDER, &primary), one(&ts, FOLDER, &font(first)));
        assert_eq!(one(&ts, OPEN_FOLDER, &primary).0, ts.font_id(&primary).unwrap());
    }
    assert!(ts.missing_glyph_font().is_none());
}

#[test]
fn installed_copy_stays_selectable_and_wins() {
    let ts = system(&[FONT]);
    let name = "Symbols Nerd Font";
    let primary = font(PRIMARY);
    let installed = Font { fallbacks: Some(FontFallbacks::from_fonts(vec![name.to_owned()])), ..primary.clone() };
    let expected = one(&ts, FOLDER, &installed);
    assert_ne!(expected.1, GlyphId(0));
    install(&*ts);
    assert_eq!(one(&ts, FOLDER, &installed), expected);
    assert!(ts.missing_glyph_font().is_none());
    // Automatic discovery may miss a symbols-only family; its private copy must not change the listed face.
    assert_eq!(one(&ts, FOLDER, &primary).1, expected.1);
    assert_eq!(one(&ts, FOLDER, &installed), expected);
    assert_eq!(ts.all_font_names().into_iter().filter(|family| family == name).count(), 1);
}

#[test]
fn ordinary_characters_and_emoji_do_not_move_to_the_private_face() {
    let ts = system(&[]);
    let font =
        Font { fallbacks: Some(FontFallbacks::from_fonts(vec!["Noto Color Emoji".to_owned()])), ..font(PRIMARY) };
    let chars = ['m', '1', '文', '→', '✓', '│', '🙂'];
    let before = chars.map(|ch| one(&ts, ch, &font));
    assert!(before[6].2);
    assert_eq!(one(&ts, '❯', &font).1, GlyphId(0));
    install(&*ts);
    assert_ne!(one(&ts, FOLDER, &font).1, GlyphId(0));
    assert_eq!(Some(one(&ts, '❯', &font).0), ts.missing_glyph_font());
    assert_eq!(chars.map(|ch| one(&ts, ch, &font)), before);
}

#[test]
fn rejects_ineligible_glyphs_even_if_the_private_face_maps_them() {
    let ts = Arc::new(CosmicTextSystem::new_without_system_fonts("Lab Text"));
    let lab_text = include_bytes!("../../tests/fixtures/lab-text.ttf").as_slice();
    ts.add_fonts(vec![Cow::Borrowed(lab_text)]).unwrap();
    // Use a face that maps ordinary characters as well as an eligible icon.
    ts.set_missing_glyph_font(REGULAR, eligible);
    let font = font("Lab Text");
    assert_ne!(one(&ts, OPEN_FOLDER, &font).1, GlyphId(0));
    for ch in ['1', '文', '→', '✓', '│'] {
        assert_eq!(one(&ts, ch, &font).1, GlyphId(0), "{ch}");
    }
}

#[test]
fn fitting_ink_does_not_change_terminal_metrics_or_cell_positions() {
    let renderer = system(&[]);
    let ts = Arc::new(TextSystem::new(renderer.clone()));
    let settings = Settings::default();
    let before = Metrics::measure(&ts, PRIMARY, 18.0, &settings);
    let text = format!("m{FOLDER}m");
    let missing = shape(&renderer, &text, &before.font);
    install(&*renderer);
    let filled = shape(&renderer, &text, &before.font);
    let after = Metrics::measure(&ts, PRIMARY, 18.0, &settings);
    assert_eq!((before.cell_w, before.line_h), (after.cell_w, after.line_h));
    assert_eq!((missing.ascent, missing.descent), (filled.ascent, filled.descent));
    let placed = |mut layout: LineLayout| {
        crate::typeset::place_on_grid(&mut layout, &[0, 1, 4], after.cell_w, 3);
        (
            layout.width,
            layout.runs.into_iter().flat_map(|r| r.glyphs.into_vec()).map(|g| g.position.x).collect::<Vec<_>>(),
        )
    };
    assert_eq!(placed(missing), placed(filled));
}

#[test]
fn full_size_with_room_but_fits_before_ink_or_the_edge() {
    let row = RowPaint {
        spans: vec![Span {
            col: 2,
            cells: 1,
            text: "X".into(),
            starts: vec![0],
            look: Look { fg: 0, bold: false, italic: false, faint: false, underline: false, strike: false },
            wide: false,
        }],
        ..RowPaint::default()
    };
    let grid = GridInk { row: &row, cols: 4, cursor_col: None, cell: size(px(10.0), px(20.0)) };
    let ink = Bounds::new(point(px(0.0), px(-10.0)), size(px(16.0), px(14.0)));
    let at = |col| fit(ink, grid.available(col, 1), grid.cell.height, px(14.0), px(1.0));
    assert!(at(0).is_none());
    for col in [1, 3] {
        let (factor, offset) = at(col).unwrap();
        assert!(ink.right() * factor + offset.x <= px(10.0));
        assert!(factor >= 0.5);
    }
}
