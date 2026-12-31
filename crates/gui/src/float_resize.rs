//! Input regions for floating cards, in cursor stacking order.

use gpui_kit::{Bounds, CursorStyle, Pixels, Point, point, px};

use crate::{
    float_shelf::FloatShelf,
    split::{Float, Placement},
    term::TerminalSize,
};

#[derive(Clone)]
pub struct HeaderDrag {
    pub(crate) block: String,
    pub(crate) drop: Option<HeaderDrop>,
    // Neither cancelling nor opening a window should have to undo a server write.
    pub(crate) preview: Option<[f64; 4]>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct HeaderDrop {
    pub(crate) wire: [f64; 4],
    pub(crate) drawn: Bounds<Pixels>,
    pub(crate) panes: Vec<DropPane>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct DropPane {
    pub(crate) block: String,
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) size: TerminalSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatDrag {
    Move,
    Resize(Handle),
}

impl FloatDrag {
    pub fn cursor(self) -> CursorStyle {
        match self {
            Self::Move => CursorStyle::ClosedHand,
            Self::Resize(handle) => handle.cursor(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Handle {
    pub fn cursor(self) -> CursorStyle {
        match self {
            Self::Left | Self::Right => CursorStyle::ResizeLeftRight,
            Self::Top | Self::Bottom => CursorStyle::ResizeUpDown,
            Self::TopLeft | Self::BottomRight => CursorStyle::ResizeUpLeftDownRight,
            Self::TopRight | Self::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        }
    }

    pub fn bounds_id(self, layer: &str) -> String {
        let direction = match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => return format!("float-resize:{layer}"),
        };
        format!("float-resize:{layer}:{direction}")
    }

    pub fn left(self) -> bool {
        matches!(self, Self::Left | Self::TopLeft | Self::BottomLeft)
    }
    pub fn right(self) -> bool {
        matches!(self, Self::Right | Self::TopRight | Self::BottomRight)
    }
    pub fn top(self) -> bool {
        matches!(self, Self::Top | Self::TopLeft | Self::TopRight)
    }
    pub fn bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }
}

pub(crate) const GRIP: f32 = 16.0;

/// Register corners last so the diagonal wins even when a very small card's corners meet.
pub fn regions(b: Bounds<Pixels>) -> impl DoubleEndedIterator<Item = (Handle, Bounds<Pixels>)> {
    use Handle::*;

    let (l, t, r, btm) = (b.left(), b.top(), b.right(), b.bottom());
    let band = px(4.0);
    let corner = px(8.0);
    let grip = px(GRIP);
    let region = |handle, x0, y0, x1, y1| (handle, Bounds::from_corners(point(x0, y0), point(x1, y1)).intersect(&b));
    [
        region(Left, l, t + corner, l + band, btm - corner),
        region(Right, r - band, t + corner, r, btm - grip),
        region(Top, l + corner, t, r - corner, t + band),
        region(Bottom, l + corner, btm - band, r - grip, btm),
        region(TopLeft, l, t, l + corner, t + corner),
        region(TopRight, r - corner, t, r, t + corner),
        region(BottomLeft, l, btm - corner, l + corner, btm),
        region(BottomRight, r - grip, btm - grip, r, btm),
    ]
    .into_iter()
    .filter(|(_, bounds)| !bounds.is_empty())
}

pub fn handle_at(bounds: Bounds<Pixels>, p: Point<Pixels>) -> Option<Handle> {
    regions(bounds).rev().find(|(_, region)| region.contains(&p)).map(|(handle, _)| handle)
}

/// A split floating card fills the gaps between its drawn panes too.
pub fn float_drawn_bounds(f: &Float, drawn: &[(String, Bounds<Pixels>)], shift: Point<Pixels>) -> Bounds<Pixels> {
    f.blocks
        .iter()
        .filter_map(|block| drawn.iter().find(|(b, _)| b == block).map(|(_, r)| *r))
        .reduce(|a, b| {
            Bounds::from_corners(
                point(a.left().min(b.left()), a.top().min(b.top())),
                point(a.right().max(b.right()), a.bottom().max(b.bottom())),
            )
        })
        .unwrap_or_else(|| Bounds { origin: f.bounds.origin + shift, ..f.bounds })
}

pub fn topmost_at<'a>(
    placement: &'a Placement,
    drawn: &[(String, Bounds<Pixels>)],
    p: Point<Pixels>,
    shelf: &FloatShelf,
) -> Option<(&'a Float, Bounds<Pixels>)> {
    placement.floats.iter().rev().filter(|f| !shelf.animating(&f.layer)).find_map(|f| {
        let bounds = float_drawn_bounds(f, drawn, Point::default());
        bounds.contains(&p).then_some((f, bounds))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_and_corners_are_inside_the_card_and_map_to_the_matching_cursors() {
        use CursorStyle::*;
        use Handle::*;

        let frame = Bounds::from_corners(point(px(100.0), px(50.0)), point(px(400.0), px(250.0)));
        for ((handle, bounds), (expected, x, y, w, h, cursor)) in regions(frame).zip([
            (Left, 100., 58., 4., 184., ResizeLeftRight),
            (Right, 396., 58., 4., 176., ResizeLeftRight),
            (Top, 108., 50., 284., 4., ResizeUpDown),
            (Bottom, 108., 246., 276., 4., ResizeUpDown),
            (TopLeft, 100., 50., 8., 8., ResizeUpLeftDownRight),
            (TopRight, 392., 50., 8., 8., ResizeUpRightDownLeft),
            (BottomLeft, 100., 242., 8., 8., ResizeUpRightDownLeft),
            (BottomRight, 384., 234., 16., 16., ResizeUpLeftDownRight),
        ]) {
            assert_eq!(handle, expected);
            assert_eq!(bounds, Bounds::from_corners(point(px(x), px(y)), point(px(x + w), px(y + h))));
            assert_eq!(handle_at(frame, bounds.center()), Some(handle));
            assert_eq!(handle.cursor(), cursor);
        }
        assert_eq!(regions(frame).count(), 8);
        assert_eq!(BottomRight.bounds_id("layer"), "float-resize:layer");
        assert_eq!(TopLeft.bounds_id("layer"), "float-resize:layer:top-left");
        for (x, y) in [(99., 100.), (400., 100.), (220., 49.), (220., 250.), (104., 100.), (220., 54.)] {
            assert_eq!(handle_at(frame, point(px(x), px(y))), None);
        }

        let tiny = Bounds::from_corners(frame.origin, frame.origin + point(px(10.0), px(6.0)));
        assert_eq!(handle_at(tiny, tiny.center()), Some(BottomRight));
        assert!(regions(tiny).all(|(_, bounds)| bounds.intersect(&tiny) == bounds));
    }
}
