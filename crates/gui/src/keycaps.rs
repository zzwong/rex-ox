//! Shortcut labels share their geometry with menus that size themselves before
//! layout and tooltips that paint directly into the pane canvas.

use gpui_kit::{prelude::*, *};

use crate::header::ui_run;

pub(crate) const HEIGHT: f32 = 17.0;
const TEXT: f32 = 11.0;
const GAP: f32 = 2.0;
const STEP_GAP: f32 = 9.0;

fn keycap_parts(hint: &str) -> impl Iterator<Item = &str> {
    // A trailing `+` is the key itself, including on an unmodified tab hint.
    let (mods, key) = match hint.strip_suffix("++") {
        Some(rest) => (rest, "+"),
        None if hint == "+" => ("", "+"),
        None => hint.rsplit_once('+').unwrap_or(("", hint)),
    };
    mods.split('+').chain([key]).filter(|part| !part.is_empty())
}

fn parts(hint: &str) -> impl Iterator<Item = (f32, &str)> {
    hint.split_whitespace().enumerate().flat_map(|(step, chord)| {
        keycap_parts(chord).enumerate().map(move |(i, key)| {
            let gap = if i != 0 {
                GAP
            } else if step != 0 {
                STEP_GAP
            } else {
                0.0
            };
            (gap, key)
        })
    })
}

fn cap_width(text: f32) -> f32 {
    (text.ceil() + 7.0).max(HEIGHT)
}

fn enter(key: &str) -> bool {
    matches!(key, "⏎" | "↩" | "Enter" | "Return")
}

pub(crate) fn width(hint: &str, mut measure: impl FnMut(&str, f32) -> f32) -> f32 {
    parts(hint).map(|(gap, key)| gap + if enter(key) { HEIGHT } else { cap_width(measure(key, TEXT)) }).sum()
}

pub(crate) struct Keycaps {
    caps: Vec<Cap>,
    ink: Hsla,
    pub width: Pixels,
}

struct Cap {
    x: f32,
    width: f32,
    label: Option<ShapedLine>,
}

impl Keycaps {
    pub(crate) fn new(hint: &str, ink: Hsla, window: &mut Window) -> Self {
        let mut x = 0.0;
        let mut caps = Vec::new();
        for (gap, key) in parts(hint) {
            let label = (!enter(key)).then(|| {
                let run = ui_run(key, ink, FontWeight::NORMAL);
                window.text_system().shape_line(key.to_owned().into(), px(TEXT), &[run], None)
            });
            let width = label.as_ref().map_or(HEIGHT, |l| cap_width(l.width.as_f32()));
            x += gap;
            caps.push(Cap { x, width, label });
            x += width;
        }
        Self { caps, ink, width: px(x) }
    }

    pub(crate) fn paint(&self, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let at = point(at.x.round(), at.y.round());
        for Cap { x, width, label } in &self.caps {
            let origin = at + point(px(*x), px(0.0));
            let bounds = Bounds::new(origin, size(px(*width), px(HEIGHT)));
            window.paint_quad(quad(
                bounds,
                px(4.0),
                self.ink.opacity(0.10),
                px(1.0),
                self.ink.opacity(0.16),
                BorderStyle::Solid,
            ));
            if let Some(line) = label {
                let start = origin + point((bounds.size.width - line.width) / 2.0, px(0.0));
                let _ = line.paint(start, px(HEIGHT), TextAlign::Left, None, window, cx);
            } else {
                // Font fallback can shrink the return glyph to a few pixels.
                let p = |x, y| origin + point(px(x), px(y));
                let mut arrow = PathBuilder::stroke(px(1.35));
                arrow.move_to(p(13.0, 4.0));
                arrow.line_to(p(13.0, 9.5));
                arrow.line_to(p(4.0, 9.5));
                arrow.move_to(p(7.0, 6.0));
                arrow.line_to(p(3.5, 9.5));
                arrow.line_to(p(7.0, 13.0));
                if let Ok(path) = arrow.build() {
                    window.paint_path(path, self.ink);
                }
            }
        }
    }
}

#[derive(IntoElement)]
struct Shortcut {
    hint: SharedString,
    ink: Hsla,
}

impl RenderOnce for Shortcut {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let caps = Keycaps::new(&self.hint, self.ink, window);
        let width = caps.width;
        canvas(|_, _, _| (), move |bounds, _, window, cx| caps.paint(bounds.origin, window, cx))
            .w(width)
            .h(px(HEIGHT))
            .flex_shrink_0()
    }
}

pub(crate) fn keycaps(hint: &str, ink: Hsla) -> Div {
    div().flex().flex_shrink_0().child(Shortcut { hint: hint.to_owned().into(), ink })
}

/// Copy mode and the palette footer spell a single chord with spaces.
pub(crate) fn spaced(hint: &str, ink: Hsla) -> Div {
    keycaps(&spaced_chord(hint), ink)
}

fn spaced_chord(hint: &str) -> String {
    hint.replace(' ', "+")
}

#[cfg(test)]
mod tests {
    use super::{GAP, STEP_GAP, keycap_parts, parts, spaced_chord};

    #[test]
    fn keycaps_keep_a_trailing_plus_as_the_key() {
        assert_eq!(keycap_parts("Ctrl++").collect::<Vec<_>>(), ["Ctrl", "+"]);
        assert_eq!(keycap_parts("Ctrl+Shift+P").collect::<Vec<_>>(), ["Ctrl", "Shift", "P"]);
    }

    #[test]
    fn copy_keys_and_footer_modifiers_belong_to_one_chord() {
        for hint in ["Ctrl D", "Shift /", "Ctrl ↩", "Ctrl +"] {
            let (modifier, key) = hint.split_once(' ').unwrap();
            assert_eq!(parts(&spaced_chord(hint)).collect::<Vec<_>>(), [(0.0, modifier), (GAP, key)]);
        }
    }

    #[test]
    fn only_steps_have_a_wide_gap_even_when_plus_is_a_step() {
        let keys = parts("Ctrl+B + Shift++").collect::<Vec<_>>();
        assert_eq!(keys, [(0.0, "Ctrl"), (GAP, "B"), (STEP_GAP, "+"), (STEP_GAP, "Shift"), (GAP, "+")]);
        assert!(keys[2].0 > keys[1].0);
    }
}
