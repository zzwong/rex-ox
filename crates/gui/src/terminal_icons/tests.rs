use std::{borrow::Cow, sync::Arc};

use gpui_kit::{
    AppContext, Bounds, Context, Font, FontFallbacks, FontId, FontRun, GlyphId, IntoElement, LineLayout,
    PlatformTextSystem, Render, TextSystem, Underline, Window, canvas, font, point, px, size,
};
use gpui_wgpu::CosmicTextSystem;
use rex_core::find::Hit;

use super::{FONT, GridInk, eligible, fit, install};
use crate::{
    marks::test_scene::{PaintedScene, SceneProbe},
    selection_paint,
    settings::{SelectionColorSource, Settings},
    stage::{Metrics, set_span},
    term::{Frame, Look, RowPaint, Span},
    theme::Theme,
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
    let options =
        gpui_kit::GlyphOptions { bold_from: Some(gpui_kit::FontWeight::NORMAL), slant_if_upright: true, aliased: true };
    let font_id = ts.font_with_options(ts.font_id(&font.clone().bold().italic()).unwrap(), options);
    let text = FOLDER.to_string();
    let line = ts.layout_line(&text, px(18.), &[FontRun { len: text.len(), font_id }]);
    assert_eq!(line.runs[0].font_id, selected, "fitting relies on the private face ID");
    assert_eq!(line.runs[0].glyphs[0].id, glyph);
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
    let automatic_before = one(&ts, FOLDER, &primary);
    assert_ne!(expected.1, GlyphId(0));
    install(&*ts);
    assert_eq!(one(&ts, FOLDER, &installed), expected);
    assert!(ts.missing_glyph_font().is_none());
    let automatic = one(&ts, FOLDER, &primary);
    if automatic_before.1 == GlyphId(0) {
        assert_eq!(Some(automatic.0), ts.missing_glyph_font());
        assert_ne!(automatic.0, expected.0);
    } else {
        assert_eq!(automatic.0, automatic_before.0);
    }
    assert_eq!(automatic.1, expected.1);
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
    let grid = GridInk {
        row: &row,
        cols: 4,
        row_index: 0,
        cursor_col: None,
        selection: None,
        hits: &[],
        cell: size(px(10.0), px(20.0)),
    };
    let ink = Bounds::new(point(px(0.0), px(-10.0)), size(px(16.0), px(14.0)));
    let at = |col| fit(ink, grid.available(col, 1), grid.cell.height, px(14.0), px(1.0));
    assert!(at(0).is_none());
    for col in [1, 3] {
        let (factor, offset) = at(col).unwrap();
        assert!(ink.right() * factor + offset.x <= px(10.0));
        assert!(factor >= 0.5);
    }
}

const CELL_W: f32 = 10.0;
const LEFT: f32 = 20.0;

struct InkScene {
    frame: Frame,
    cursor: Option<u16>,
    hits: Vec<Hit>,
    selection_paper: SelectionColorSource,
}

impl InkScene {
    fn new(text: &str, cols: u16) -> Self {
        let starts: Vec<_> = text.char_indices().map(|(i, _)| i as u32).collect();
        let span = Span {
            col: 0,
            cells: starts.len() as u16,
            text: text.into(),
            starts,
            look: Look { fg: 0xffffff, bold: false, italic: false, faint: false, underline: false, strike: false },
            wide: false,
        };
        let row = RowPaint { spans: vec![span], ..RowPaint::default() };
        Self {
            frame: Frame { cols, rows: vec![row], ..Frame::default() },
            cursor: None,
            hits: Vec::new(),
            selection_paper: SelectionColorSource::Theme,
        }
    }

    fn draw(self) -> (PaintedScene, Vec<Underline>) {
        let renderer = system(&[]);
        install(&*renderer);
        let probe = SceneProbe::default();
        let mut app = probe.app_with_text_system(renderer);
        let window = app.open_window(size(px(120.0), px(80.0)), |_, cx| cx.new(|_| self)).unwrap();
        app.simulate_window_scale_factor_change(window.into(), 1.0);
        app.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            (probe.capture(window), window.painted_underlines())
        })
        .unwrap()
    }
}

impl Render for InkScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let frame = self.frame.clone();
        let cursor = self.cursor;
        let hits = self.hits.clone();
        let paper = self.selection_paper;
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                let row = &frame.rows[0];
                let mut m = Metrics::measure(window.text_system(), PRIMARY, 18.0, &Settings::default());
                m.cell_w = px(CELL_W);
                let grid = GridInk {
                    row,
                    cols: frame.cols,
                    row_index: 0,
                    cursor_col: cursor,
                    selection: selection_paint::row_runs(
                        &frame,
                        0,
                        &Theme::kiln(),
                        (SelectionColorSource::Theme, paper),
                    ),
                    hits: &hits,
                    cell: size(m.cell_w, m.line_h),
                };
                let span = &row.spans[0];
                let line = set_span(span, &m, span.look.color(), window.text_system());
                grid.paint(&line, span, point(px(LEFT), px(20.0)), window, cx);
            },
        )
    }
}

fn folder_right(scene: InkScene) -> f32 {
    let (scene, _) = scene.draw();
    assert_eq!(scene.glyphs.len(), 1);
    scene.glyphs[0].bounds.right().as_f32()
}

#[test]
fn shrinks_a_folder_at_cursor_selection_find_and_background_edges() {
    let folder = || InkScene::new("\u{f07b}", 2);
    let edge = LEFT + CELL_W;
    assert!(folder_right(folder()) > edge, "the folder can borrow a plain blank");
    for col in [0, 1] {
        let mut scene = folder();
        scene.cursor = Some(col);
        assert!(folder_right(scene) <= edge, "cursor in column {col}");

        let mut scene = folder();
        scene.frame.selection = vec![Some((col, col))];
        assert!(folder_right(scene) <= edge, "selection in column {col}");

        let mut scene = folder();
        scene.hits.push(Hit { row: 0, from: col, to: col, selected: col == 0 });
        assert!(folder_right(scene) <= edge, "Find match in column {col}");

        let mut scene = folder();
        scene.frame.rows[0].bgs = vec![(col, 1, 0x123456)];
        assert!(folder_right(scene) <= edge, "background in column {col}");
    }

    let mut scene = folder();
    scene.frame.selection = vec![Some((0, 1))];
    scene.frame.rows[0].bgs = vec![(0, 2, 0x123456)];
    scene.hits.push(Hit { row: 0, from: 0, to: 1, selected: true });
    scene.hits.push(Hit { row: 1, from: 0, to: 0, selected: false });
    assert!(folder_right(scene) > edge, "both cells have the same paper");

    let mut scene = folder();
    scene.frame.selection = vec![Some((0, 1))];
    scene.frame.rows[0].selection_fgs = vec![(0, 1, 0xffffff)];
    scene.selection_paper = SelectionColorSource::CellForeground;
    assert!(folder_right(scene) <= edge, "cell-sourced selection paper changes inside the selection");
}

#[test]
fn fitted_icon_decorations_cover_only_their_cell() {
    for (underline, strike) in [(true, false), (false, true)] {
        let mut scene = InkScene::new("\u{e0b0}", 2);
        scene.frame.rows[0].spans[0].look.underline = underline;
        scene.frame.rows[0].spans[0].look.strike = strike;
        let (scene, rules) = scene.draw();
        assert_eq!(scene.glyphs.len(), 1);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].bounds.left().as_f32(), LEFT, "underline={underline}, strike={strike}");
        assert_eq!(rules[0].bounds.right().as_f32(), LEFT + CELL_W, "underline={underline}, strike={strike}");
    }
}

#[test]
fn fits_icons_first_last_and_adjacent_without_displacing_neighbours() {
    let (plain, _) = InkScene::new("m", 1).draw();
    let plain = plain.glyphs[0].bounds;
    for text in ["\u{f07b}\u{f07b}m\u{f07b}", "m\u{f07b}\u{f07b}m"] {
        let (mut scene, _) = InkScene::new(text, 4).draw();
        assert_eq!(scene.glyphs.len(), 4, "{text}");
        scene.glyphs.sort_by(|a, b| a.bounds.left().as_f32().total_cmp(&b.bounds.left().as_f32()));
        for (col, (ch, glyph)) in text.chars().zip(scene.glyphs).enumerate() {
            let x = CELL_W * col as f32;
            if ch == FOLDER {
                let left = LEFT + x;
                assert!(glyph.bounds.left().as_f32() >= left, "{text}, column {col}: {:?}", glyph.bounds);
                assert!(glyph.bounds.right().as_f32() <= left + CELL_W, "{text}, column {col}: {:?}", glyph.bounds);
            } else {
                assert_eq!(glyph.bounds.left().as_f32(), plain.left().as_f32() + x, "{text}, column {col}");
                assert_eq!(glyph.bounds.size, plain.size, "{text}, column {col}");
            }
        }
    }
}
