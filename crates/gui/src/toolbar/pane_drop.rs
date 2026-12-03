//! Drop targets follow the toolbar's paint, including the scroll and reveal masks.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{prelude::*, *};

use super::PILL_H;
use crate::{
    theme::{alpha, color},
    workspace::Workspace,
};

pub(super) const PLACEHOLDER_WIDTH: f32 = 100.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaneDropStripHit {
    Tab(String),
    NewTab,
}

pub(super) enum Part {
    Tab(String),
    Close(String),
    Session,
    Tail,
}

impl Part {
    fn bounds_id(&self) -> SharedString {
        match self {
            Self::Tab(id) => format!("pane-drop-tab:{id}").into(),
            Self::Close(id) => format!("pane-drop-close:{id}").into(),
            Self::Session => "pane-drop-session".into(),
            Self::Tail => "pane-drop-tail".into(),
        }
    }
}

struct Area {
    part: Part,
    bounds: Bounds<Pixels>,
    visible: Bounds<Pixels>,
}

impl Area {
    fn clipped(part: Part, bounds: Bounds<Pixels>, mask: Bounds<Pixels>) -> Option<Self> {
        let visible = bounds.intersect(&mask);
        (!visible.is_empty()).then_some(Self { part, bounds, visible })
    }
}

#[derive(Clone, Default)]
pub(super) struct PaneDropStrip(Rc<RefCell<Vec<Area>>>);

impl PaneDropStrip {
    pub(super) fn frame_start(&self) -> impl IntoElement + use<> {
        let strip = self.clone();
        canvas(|_, _, _| (), move |_, (), _, _| strip.clear()).absolute().size(px(0.0))
    }

    fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub(super) fn hit(&self, at: Point<Pixels>) -> Option<PaneDropStripHit> {
        // Animated pills can overlap. A visible close button wins over its
        // own pill, but not over a pill painted later on top of it.
        let areas = self.0.borrow();
        match &areas.iter().rev().find(|a| a.visible.contains(&at))?.part {
            Part::Tab(id) => Some(PaneDropStripHit::Tab(id.clone())),
            Part::Session | Part::Tail => Some(PaneDropStripHit::NewTab),
            Part::Close(_) => None,
        }
    }

    pub(super) fn watch<T: ParentElement>(&self, element: T, part: Part) -> T {
        element.child(self.measure(part).size_full())
    }

    pub(super) fn watch_close<T: ParentElement>(&self, element: T, tab: String, dragging: bool) -> T {
        // The usual close control already has a bounds ID outside a pane drag.
        element.child(self.measure_area(Part::Close(tab), dragging).size_full())
    }

    pub(super) fn measure(&self, part: Part) -> impl Styled + IntoElement + use<> {
        self.measure_area(part, true)
    }

    fn measure_area(&self, part: Part, report: bool) -> impl Styled + IntoElement + use<> {
        let strip = self.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let Some(area) = Area::clipped(part, bounds, window.content_mask().bounds) else { return };
                if report && crate::bounds::enabled() {
                    crate::bounds::painted(area.part.bounds_id(), area.visible, window);
                }
                strip.0.borrow_mut().push(area);
            },
        )
        .absolute()
        .top_0()
        .left_0()
    }

    fn paint_preview(&self, hit: PaneDropStripHit, accent: u32, window: &mut Window) {
        let areas = self.0.borrow();
        let area = areas.iter().rev().find(|a| match (&hit, &a.part) {
            (PaneDropStripHit::Tab(tab), Part::Tab(id)) => tab == id,
            (PaneDropStripHit::NewTab, Part::Tail) => true,
            _ => false,
        });
        let Some(area) = area else { return };
        let placeholder = hit == PaneDropStripHit::NewTab;
        let bounds = if placeholder {
            Bounds::new(
                point(area.bounds.left(), area.bounds.center().y - px(PILL_H / 2.0)),
                size(area.bounds.size.width.min(px(PLACEHOLDER_WIDTH)), px(PILL_H)),
            )
        } else {
            area.bounds
        };
        window.with_content_mask(Some(ContentMask { bounds: area.visible }), |window| {
            window.paint_quad(quad(
                bounds,
                px(PILL_H / 2.0),
                alpha(accent, if placeholder { 0.16 } else { 0.0 }),
                px(1.5),
                color(accent),
                BorderStyle::Solid,
            ));
            if placeholder && bounds.size.width >= px(16.0) {
                let center = bounds.center();
                for stroke in [size(px(10.0), px(1.5)), size(px(1.5), px(10.0))] {
                    let origin = point(center.x - stroke.width / 2.0, center.y - stroke.height / 2.0);
                    window.paint_quad(fill(Bounds::new(origin, stroke), color(accent)).corner_radii(px(0.75)));
                }
            }
        });
    }
}

/// Runs after the strip's other painters so the outline follows the same
/// geometry as the release, even while a spring moves the strip.
pub(super) fn preview(accent: u32, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let workspace = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, (), window, cx| {
            let Some(workspace) = workspace.upgrade() else { return };
            let ws = workspace.read(cx);
            if let Some(hit) = ws.tiled_drag_strip_preview() {
                ws.toolbar.pane_drop.paint_preview(hit, accent, window);
            }
        },
    )
    .absolute()
    .size(px(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn layout(parts: impl IntoIterator<Item = (Part, Bounds<Pixels>, Bounds<Pixels>)>) -> PaneDropStrip {
        let strip = PaneDropStrip::default();
        strip
            .0
            .borrow_mut()
            .extend(parts.into_iter().filter_map(|(part, bounds, mask)| Area::clipped(part, bounds, mask)));
        strip
    }

    #[::core::prelude::v1::test]
    fn hits_only_the_visible_label_tail_and_pills_including_the_source() {
        let row = rect(0.0, 0.0, 236.0, 24.0);
        let lane = rect(80.0, 0.0, 110.0, 24.0);
        let strip = layout([
            (Part::Session, rect(8.0, -4.0, 60.0, 34.0), row),
            (Part::Tab("source".into()), rect(71.0, -2.0, 52.0, 28.0), lane),
            (Part::Tab("other".into()), rect(125.0, -2.0, 80.0, 28.0), lane),
            (Part::Tab("scrolled out".into()), rect(205.0, -2.0, 60.0, 28.0), lane),
            (Part::Tail, rect(194.0, -6.0, 54.0, 38.0), row),
        ]);
        let at = |x, y| strip.hit(point(px(x), px(y)));
        assert_eq!(at(8.0, 0.0), Some(PaneDropStripHit::NewTab));
        assert_eq!(at(80.0, 0.0), Some(PaneDropStripHit::Tab("source".into())));
        assert_eq!(at(189.0, 23.0), Some(PaneDropStripHit::Tab("other".into())));
        assert_eq!(at(213.0, 10.0), Some(PaneDropStripHit::NewTab));
        for (x, y) in [
            (4.0, 10.0),   // toolbar padding
            (74.0, 10.0),  // left-clipped source
            (124.0, 10.0), // gap between pills
            (190.0, 10.0), // right-clipped other tab
            (236.0, 10.0), // outside the tail, on the toolbar controls
            (8.0, -1.0),   // label above the mask
            (95.0, 24.0),  // pill below the mask
            (213.0, 24.0), // tail below the mask
            (300.0, 40.0), // outside the toolbar
        ] {
            assert_eq!(at(x, y), None, "{x}, {y}");
        }
        strip.clear();
        assert_eq!(at(8.0, 0.0), None);
        assert_eq!(at(80.0, 0.0), None);
        assert_eq!(at(213.0, 10.0), None);
    }

    #[::core::prelude::v1::test]
    fn only_the_painted_close_area_blocks_its_pill() {
        let row = rect(40.0, 8.0, 140.0, 28.0);
        let close_mask = rect(130.0, 12.0, 14.0, 20.0);
        let strip = layout([
            (Part::Tab("first".into()), rect(40.0, 8.0, 120.0, 28.0), row),
            (Part::Close("first".into()), rect(130.0, 12.0, 20.0, 20.0), close_mask),
            (Part::Tab("second".into()), rect(140.0, 8.0, 100.0, 28.0), row),
            (Part::Close("second".into()), rect(207.0, 12.0, 20.0, 20.0), row),
        ]);
        let at = |x, y| strip.hit(point(px(x), px(y)));
        assert_eq!(at(130.0, 12.0), None);
        assert_eq!(at(130.0, 32.0), Some(PaneDropStripHit::Tab("first".into())));
        assert_eq!(at(140.0, 12.0), Some(PaneDropStripHit::Tab("second".into())));
        assert_eq!(strip.0.borrow().len(), 3, "the close button outside the scroll mask is not recorded");
        let strip = layout([
            (Part::Tab("first".into()), rect(40.0, 8.0, 120.0, 28.0), row),
            (Part::Close("first".into()), rect(130.0, 12.0, 20.0, 20.0), close_mask),
        ]);
        assert_eq!(strip.hit(point(px(144.0), px(12.0))), Some(PaneDropStripHit::Tab("first".into())));
    }
}
