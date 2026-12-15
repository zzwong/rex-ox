//! How terminal text is set: the face a cell's attributes take, where a
//! row's text is cut into separate runs for the shaper, and how the shaped
//! glyphs go back onto the cell grid.

use std::{borrow::Cow, ops::Range};

use gpui_kit::{FontFeatures, FontStyle, FontWeight, LineLayout, Pixels, ShapedGlyph, ShapedGlyphs};

use crate::{
    settings::{self, RenderBoldItalic},
    term::{RowPaint, Span},
};

/// The OpenType features terminal text is shaped with. Off turns off every
/// feature the shaper applies by default that joins characters, since a
/// monospace font may put its ligatures in any of them.
pub fn features(ligatures: bool) -> FontFeatures {
    let on = u32::from(ligatures);
    FontFeatures(std::sync::Arc::new(["calt", "clig", "liga"].iter().map(|t| ((*t).to_owned(), on)).collect()))
}

/// The next heavier step, as CSS's `bolder` takes it, so bold text stays
/// heavier than its neighbours at any chosen weight.
pub fn bolder(weight: f32) -> f32 {
    if weight < 350.0 {
        400.0
    } else if weight < 550.0 {
        700.0
    } else {
        900.0
    }
}

/// The weight and slant the terminal's base text is drawn in, before a cell's
/// own bold and italic: the named face the Font style setting chose, else the
/// Font weight and Font style settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Base {
    /// The OpenType weight class, 100 to 900.
    pub weight: u16,
    /// The Font style itself is Bold, so the base text takes the bolder step.
    pub bold: bool,
    pub italic: bool,
}

impl Base {
    /// The weight class and slant the base text is drawn in, which is the face
    /// the terminal font resolves to.
    pub fn drawn(self) -> (u16, bool) {
        (if self.bold { bolder(f32::from(self.weight)).round() as u16 } else { self.weight }, self.italic)
    }
}

/// The base face of `settings`: the installed face of the terminal font named
/// by Font style, as long as that family still has it, else what Font weight
/// and Font style name on their own.
pub fn base(settings: &settings::Settings) -> Base {
    if let Some(base) = named_face(settings) {
        return base;
    }
    use settings::FontStyle as Chosen;
    let chosen = settings.font_style;
    Base {
        weight: settings.font_weight,
        bold: matches!(chosen, Chosen::Bold | Chosen::BoldItalic),
        italic: matches!(chosen, Chosen::Italic | Chosen::BoldItalic),
    }
}

/// The face `settings` names, if the family it was chosen from is still the
/// terminal font and still installs it. Falls back to no face rather than to
/// another family's face of the same name, and reads the face list from the
/// cache only: this runs in layout, so fontconfig is read elsewhere.
fn named_face(settings: &settings::Settings) -> Option<Base> {
    let family = settings.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
    let face = settings.font_face.as_ref()?;
    if !face.family.eq_ignore_ascii_case(family) {
        return None;
    }
    let face = crate::settings_window::model::cached_face(family, &face.style)?;
    Some(Base { weight: face.weight, bold: false, italic: face.italic })
}

/// The weight and slant text is drawn in. `base` is the face the terminal's
/// text is set in, from Font style, Font weight and the font's own faces;
/// `bold` and `italic` are a cell's own attributes, drawn only where `render`
/// allows.
pub fn face(
    base: Base,
    bold: bool,
    italic: bool,
    render: RenderBoldItalic,
    bold_weight: Option<u16>,
) -> (FontWeight, FontStyle) {
    let italic = base.italic || (italic && render.italic());
    let w = f32::from(base.weight);
    // Keep the requested weight for the shaper. Each fallback can have a
    // different set of static faces or a different variable axis range.
    let weight = if bold && render.bold() {
        bold_weight.map_or_else(|| bolder(w), f32::from)
    } else {
        f32::from(base.drawn().0)
    };
    (FontWeight(weight), if italic { FontStyle::Italic } else { FontStyle::Normal })
}

/// Columns of `row` where its text is shaped apart when ligatures are on:
/// the edges of each background, so a ligature never spans two, and the
/// edges of the cursor's cells, so the character under the cursor shows as
/// itself. Spans already end where the text's color or style changes.
pub fn cuts(row: &RowPaint, cursor: Option<(u16, u16)>) -> Vec<u16> {
    let mut out: Vec<u16> = row.bgs.iter().flat_map(|&(x, n, _)| [x, x.saturating_add(n)]).collect();
    if let Some((col, width)) = cursor {
        out.extend([col, col.saturating_add(width)]);
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The span's cells, counted from its first, split at the columns in
/// `cuts`. A double-width character is never split.
pub fn pieces(span: &Span, cuts: &[u16]) -> Vec<Range<u16>> {
    let end = span.col.saturating_add(span.cells);
    let mut out = Vec::new();
    let mut from = 0;
    if !span.wide {
        for &c in cuts.iter().filter(|&&c| span.col < c && c < end) {
            out.push(from..c - span.col);
            from = c - span.col;
        }
    }
    out.push(from..span.cells);
    out
}

/// The part of `span` over cells `cells`, counted from its first.
pub fn sub_span(span: &Span, cells: Range<u16>) -> Cow<'_, Span> {
    if cells.start == 0 && cells.end >= span.cells {
        return Cow::Borrowed(span);
    }
    let at = |i: u16| span.starts.get(usize::from(i)).map_or(span.text.len(), |&s| s as usize);
    let (from, to) = (at(cells.start), at(cells.end));
    Cow::Owned(Span {
        col: span.col + cells.start,
        cells: cells.end - cells.start,
        text: span.text[from..to].to_owned(),
        starts: span.starts[usize::from(cells.start)..usize::from(cells.end)]
            .iter()
            .map(|&s| s - from as u32)
            .collect(),
        look: span.look,
        wide: span.wide,
    })
}

/// Moves every glyph of a shaped span onto the cell its text starts in,
/// keeping its offset from that cell's first glyph, and makes the line as
/// wide as its cells. GPUI's forced width counts glyphs rather than
/// cells, so a ligature that joins two characters into one glyph would put
/// every later glyph a cell early, and it leaves alone a glyph within a
/// pixel of its cell, so a font whose advance isn't a whole pixel would
/// sit a fraction of a pixel off the grid.
pub fn place_on_grid(layout: &mut LineLayout, starts: &[u32], cell_w: Pixels, cells: u16) {
    layout.width = cell_w * f32::from(cells);
    // GPUI lends glyphs mutably only as a whole buffer. Only positions move
    // here, so each run keeps its glyphs' source order.
    let mut runs: Vec<Vec<ShapedGlyph>> =
        layout.runs.iter_mut().map(|r| std::mem::take(&mut r.glyphs).into_vec()).collect();
    place_glyphs(&mut runs, starts, cell_w);
    for (run, glyphs) in layout.runs.iter_mut().zip(runs) {
        run.glyphs = ShapedGlyphs::from_vec(glyphs);
    }
}

fn place_glyphs(runs: &mut [Vec<ShapedGlyph>], starts: &[u32], cell_w: Pixels) {
    // In ordinary terminal text the shaper returns one glyph per cell in
    // cell order. No search or scratch space is needed to place that run.
    if runs.iter().flatten().map(|g| g.index).eq(starts.iter().map(|&i| i as usize)) {
        for (cell, g) in runs.iter_mut().flatten().enumerate() {
            g.position.x = cell_w * cell as f32;
        }
        return;
    }
    let cell_of = |index: usize| starts.partition_point(|&s| s as usize <= index).saturating_sub(1);
    let mut first: Vec<Option<Pixels>> = vec![None; starts.len().max(1)];
    for g in runs.iter().flatten() {
        first[cell_of(g.index)].get_or_insert(g.position.x);
    }
    for g in runs.iter_mut().flatten() {
        let c = cell_of(g.index);
        let lead = first[c].unwrap_or(g.position.x);
        g.position.x = cell_w * c as f32 + (g.position.x - lead);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{FontId, GlyphId, ShapedGlyph, ShapedRun, point, px};

    use super::*;
    use crate::term::Look;

    fn span(col: u16, cells: &[&str]) -> Span {
        let mut starts = Vec::new();
        let mut text = String::new();
        for c in cells {
            starts.push(text.len() as u32);
            text.push_str(c);
        }
        Span {
            col,
            cells: cells.len() as u16,
            text,
            look: Look { fg: 0, bold: false, italic: false, faint: false, underline: false, strike: false },
            wide: false,
            starts,
        }
    }

    fn layout(glyphs: &[(usize, f32)]) -> LineLayout {
        LineLayout {
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: glyphs
                    .iter()
                    .map(|&(index, x)| ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(x), px(0.0)),
                        index,
                        is_emoji: false,
                    })
                    .collect(),
            }],
            ..LineLayout::default()
        }
    }

    fn xs(l: &LineLayout) -> Vec<f32> {
        l.runs[0].glyphs.iter().map(|g| g.position.x.as_f32()).collect()
    }

    #[test]
    fn off_turns_every_joining_feature_off_and_on_turns_them_on() {
        assert_eq!(features(false).tag_value_list(), &[("calt".into(), 0), ("clig".into(), 0), ("liga".into(), 0)]);
        assert_eq!(features(true).tag_value_list(), &[("calt".into(), 1), ("clig".into(), 1), ("liga".into(), 1)]);
    }

    #[test]
    fn bold_steps_up_from_the_chosen_weight() {
        let regular = Base { weight: 400, bold: false, italic: false };
        let w = |weight, bold| face(Base { weight, ..regular }, bold, false, RenderBoldItalic::Both, None).0.0;
        assert_eq!(w(400, false), 400.0);
        assert_eq!(w(400, true), 700.0);
        assert_eq!(w(300, true), 400.0);
        assert_eq!(w(500, true), 700.0);
        assert_eq!(w(600, true), 900.0);
        assert_eq!(w(900, true), 900.0);
    }

    #[test]
    fn bold_weight_overrides_only_rendered_bold_cells() {
        let base = Base { weight: 400, bold: false, italic: false };
        for italic in [false, true] {
            let style = if italic { FontStyle::Italic } else { FontStyle::Normal };
            assert_eq!(face(base, true, italic, RenderBoldItalic::Both, Some(550)), (FontWeight(550.), style));
            assert_eq!(face(base, false, italic, RenderBoldItalic::Both, Some(550)), (FontWeight(400.), style));
            assert_eq!(face(base, true, italic, RenderBoldItalic::ItalicOnly, Some(550)), (FontWeight(400.), style));
        }
        let heavy = Base { bold: true, ..base };
        assert_eq!(
            face(heavy, true, true, RenderBoldItalic::Neither, Some(550)),
            (FontWeight(700.), FontStyle::Normal)
        );
    }

    #[test]
    fn render_bold_and_italic_drops_the_attributes_it_leaves_out() {
        let regular = (FontWeight(400.0), FontStyle::Normal);
        let both = (FontWeight(700.0), FontStyle::Italic);
        let base = Base { weight: 400, bold: false, italic: false };
        let cell = |render| face(base, true, true, render, None);
        assert_eq!(cell(RenderBoldItalic::Both), both);
        assert_eq!(cell(RenderBoldItalic::BoldOnly), (FontWeight(700.0), FontStyle::Normal));
        assert_eq!(cell(RenderBoldItalic::ItalicOnly), (FontWeight(400.0), FontStyle::Italic));
        assert_eq!(cell(RenderBoldItalic::Neither), regular);
        // The chosen Font style is the font's own face, not a program's attribute.
        let chosen = face(Base { bold: true, italic: true, ..base }, false, false, RenderBoldItalic::Neither, None);
        assert_eq!(chosen, both);
    }

    #[test]
    fn the_base_face_is_the_font_styles_own_face_or_an_installed_one() {
        let with = |style, face| settings::Settings { font_style: style, font_face: face, ..Default::default() };
        let plain = Base { weight: 400, bold: false, italic: false };
        assert_eq!(base(&with(settings::FontStyle::Regular, None)), plain);
        assert_eq!(base(&with(settings::FontStyle::BoldItalic, None)), Base { weight: 400, bold: true, italic: true });
        assert_eq!(base(&with(settings::FontStyle::Regular, None)).drawn(), (400, false));
        assert_eq!(base(&with(settings::FontStyle::Bold, None)).drawn(), (700, false));

        // A face the family still installs decides the weight and slant.
        let family = "Face Fixture Mono";
        crate::settings_window::model::remember_faces(
            family,
            Some(vec![crate::settings_window::model::FontFaceInfo {
                style: "Light".to_owned(),
                weight: 300,
                italic: false,
            }]),
        );
        let face = |style: &str| Some(settings::FontFace { family: family.to_owned(), style: style.to_owned() });
        let chosen = settings::Settings {
            font_family: Some(family.to_owned()),
            ..with(settings::FontStyle::Regular, face("Light"))
        };
        assert_eq!(base(&chosen).drawn(), (300, false));
        // A name the family doesn't install draws what Font style and weight say.
        let missing = settings::Settings {
            font_family: Some(family.to_owned()),
            ..with(settings::FontStyle::Regular, face("Heavy"))
        };
        assert_eq!(base(&missing), plain);
        // Nor does a face chosen from another family carry over.
        let other = settings::Settings {
            font_family: Some("Another Fixture".to_owned()),
            ..with(settings::FontStyle::Regular, face("Light"))
        };
        assert_eq!(base(&other), plain);
    }

    #[test]
    fn a_row_is_cut_at_background_edges_and_around_the_cursor() {
        let row = RowPaint { bgs: vec![(2, 3, 0x112233), (5, 1, 0x445566)], ..RowPaint::default() };
        assert_eq!(cuts(&row, None), vec![2, 5, 6]);
        assert_eq!(cuts(&row, Some((8, 1))), vec![2, 5, 6, 8, 9]);
        assert_eq!(cuts(&RowPaint::default(), Some((0, 2))), vec![0, 2]);
    }

    #[test]
    fn pieces_split_a_span_only_inside_it() {
        let s = span(3, &["a", "-", ">", "b"]);
        assert_eq!(pieces(&s, &[]), vec![0..4]);
        assert_eq!(pieces(&s, &[0, 3, 7, 9]), vec![0..4]);
        assert_eq!(pieces(&s, &[4, 5]), vec![0..1, 1..2, 2..4]);
        let wide = Span { wide: true, cells: 2, ..span(3, &["漢"]) };
        assert_eq!(pieces(&wide, &[4]), vec![0..2]);
    }

    #[test]
    fn a_piece_keeps_its_cells_text_and_columns() {
        let s = span(3, &["a", "e\u{301}", "-", ">"]);
        let p = sub_span(&s, 1..3);
        assert_eq!((p.col, p.cells, p.text.as_str()), (4, 2, "e\u{301}-"));
        assert_eq!((p.cell_text(0), p.cell_text(1)), ("e\u{301}", "-"));
        assert!(matches!(sub_span(&s, 0..4), Cow::Borrowed(whole) if *whole == s));
        let tail = sub_span(&s, 3..4);
        assert_eq!((tail.col, tail.text.as_str(), tail.starts.as_slice()), (6, ">", &[0][..]));
    }

    #[test]
    fn glyphs_land_on_their_cells_when_the_advance_is_not_a_whole_pixel() {
        // A 8.4 px advance on an 8 px cell, as JetBrains Mono at 14 px.
        let s = span(0, &["0", "1", "2", "3"]);
        let mut l = layout(&[(0, 0.0), (1, 8.4), (2, 16.8), (3, 25.2)]);
        place_on_grid(&mut l, &s.starts, px(8.0), s.cells);
        assert_eq!(xs(&l), vec![0.0, 8.0, 16.0, 24.0]);
        assert_eq!(l.width, px(32.0));
    }

    #[test]
    fn a_ligature_of_one_glyph_keeps_the_cells_after_it_in_place() {
        // "a->b" where the font joins "->" into one glyph two cells wide.
        let s = span(0, &["a", "-", ">", "b"]);
        let mut l = layout(&[(0, 0.0), (1, 8.4), (3, 25.2)]);
        place_on_grid(&mut l, &s.starts, px(8.0), s.cells);
        assert_eq!(xs(&l), vec![0.0, 8.0, 24.0]);
    }

    #[test]
    fn a_ligature_of_spacer_glyphs_keeps_every_cell() {
        // Fonts like Fira Code and JetBrains Mono keep a glyph per cell, an
        // empty spacer then the joined symbol, which may have no advance.
        let s = span(0, &["=", "=", "=", "x"]);
        let mut l = layout(&[(0, 0.0), (1, 0.0), (2, 0.0), (3, 25.2)]);
        place_on_grid(&mut l, &s.starts, px(8.0), s.cells);
        assert_eq!(xs(&l), vec![0.0, 8.0, 16.0, 24.0]);
    }

    #[test]
    fn reordered_glyphs_keep_the_cells_they_came_from() {
        let s = span(0, &["א", "ב"]);
        let mut l = layout(&[(2, 0.0), (0, 8.4)]);
        place_on_grid(&mut l, &s.starts, px(8.0), s.cells);
        assert_eq!(xs(&l), vec![8.0, 0.0]);
    }

    #[test]
    fn a_combining_mark_keeps_its_offset_from_its_base() {
        let s = span(0, &["a", "e\u{301}", "x"]);
        let mut l = layout(&[(0, 0.0), (1, 8.4), (2, 9.1), (4, 16.8)]);
        place_on_grid(&mut l, &s.starts, px(8.0), s.cells);
        let got = xs(&l);
        assert_eq!((got[0], got[1], got[3]), (0.0, 8.0, 16.0));
        assert!((got[2] - 8.7).abs() < 1e-4);
    }
}
