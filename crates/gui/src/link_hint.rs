//! Paint-only site hint, in the same layer as the terminal pane.

use gpui_kit::{
    App, BorderStyle, Bounds, FontWeight, Pixels, Point, SharedString, Size, TextAlign, Window, point, px, quad, size,
};

use crate::{
    header::ui_run,
    theme::{Theme, alpha},
};

#[cfg(test)]
thread_local! {
    pub(crate) static PAINTED_SITE: std::cell::Cell<Option<SharedString>> = const { std::cell::Cell::new(None) };
}

const INSET: f32 = 6.0;
const PADDING_X: f32 = 6.0;
const HEIGHT: f32 = 20.0;

fn place(
    content: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    card: Size<Pixels>,
    pointer: Point<Pixels>,
) -> Option<Bounds<Pixels>> {
    let inset = px(INSET);
    if card.width + inset * 2.0 > content.size.width || card.height + inset * 2.0 > content.size.height {
        return None;
    }
    let x = content.left() + inset;
    [content.bottom() - inset - card.height, content.top() + inset]
        .into_iter()
        .map(|y| Bounds { origin: point(x, y), size: card })
        .find(|bounds| !bounds.dilate(px(4.0)).contains(&pointer))
        .filter(|bounds| clip.contains(&bounds.origin) && clip.contains(&bounds.bottom_right()))
}

pub(crate) fn paint(
    site: &SharedString,
    content: Bounds<Pixels>,
    pointer: Point<Pixels>,
    theme: &Theme,
    covered: impl FnOnce(Bounds<Pixels>) -> bool,
    window: &mut Window,
    cx: &mut App,
) {
    let run = ui_run(site, alpha(theme.text, 1.0), FontWeight::NORMAL);
    let line = window.text_system().shape_line(site.clone(), px(12.0), &[run], None);
    let height = px(HEIGHT);
    let card = size(line.width + px(2.0 * PADDING_X), height);
    let Some(bounds) = place(content, window.content_mask().bounds, card, pointer) else { return };
    if covered(bounds) {
        return;
    }
    window.paint_quad(quad(
        bounds,
        px(4.0),
        alpha(theme.raised, 1.0),
        px(1.0),
        alpha(theme.faint, 0.55),
        BorderStyle::Solid,
    ));
    let at = bounds.origin + point(px(PADDING_X), px(0.0));
    let _ = line.paint(at, height, TextAlign::Left, None, window, cx);
    #[cfg(test)]
    PAINTED_SITE.set(Some(site.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(20.0), px(40.0)), size: size(px(width), px(height)) }
    }

    #[test]
    fn starts_at_the_bottom_and_moves_under_the_header_to_avoid_the_pointer() {
        let content = pane(200.0, 140.0);
        let card = size(px(100.0), px(HEIGHT));
        let bottom = place(content, content, card, point(px(30.0), px(60.0))).unwrap();
        assert_eq!(bottom.origin, point(px(26.0), px(154.0)));
        let top = place(content, content, card, point(px(30.0), px(158.0))).unwrap();
        assert_eq!(top.origin, point(px(26.0), px(46.0)));
    }

    #[test]
    fn hides_the_entire_site_if_it_cannot_fit_away_from_the_pointer() {
        let card = size(px(100.0), px(HEIGHT));
        for (content, pointer) in [
            (pane(111.0, 120.0), point(px(100.0), px(100.0))),
            (pane(200.0, 31.0), point(px(100.0), px(100.0))),
            (pane(200.0, 32.0), point(px(30.0), px(60.0))),
        ] {
            assert!(place(content, content, card, pointer).is_none());
        }
    }

    #[test]
    fn shows_fractional_bounds_only_when_the_entire_card_is_in_the_clip() {
        let content = Bounds { origin: point(px(272.25), px(206.5)), size: size(px(200.0), px(140.0)) };
        let card = size(px(172.1), px(HEIGHT));
        let pointer = point(px(300.0), px(230.0));
        assert!(place(content, content, card, pointer).is_some());
        assert!(place(content, content.dilate(px(-7.0)), card, pointer).is_none());
    }
}
