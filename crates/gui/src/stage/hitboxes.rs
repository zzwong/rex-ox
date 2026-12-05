use gpui_kit::{Bounds, CursorStyle, Hitbox, HitboxBehavior, Pixels, Point, Window, px};

use crate::{
    float_resize::{self, float_drawn_bounds},
    header,
    split::Divider,
    workspace::Workspace,
};

pub(super) enum StageCursor {
    Fixed(CursorStyle),
    Terminal,
    Divider(CursorStyle),
}

impl StageCursor {
    fn pane(terminal: bool) -> Self {
        if terminal { Self::Terminal } else { Self::Fixed(CursorStyle::Arrow) }
    }

    fn divider(d: &Divider) -> Self {
        Self::Divider(if d.is_vertical_line() { CursorStyle::ResizeLeftRight } else { CursorStyle::ResizeUpDown })
    }
}

impl Workspace {
    pub(super) fn stage_cursor_hits(
        &self,
        drawn: &[(String, Bounds<Pixels>)],
        shift: Point<Pixels>,
        window: &mut Window,
    ) -> Vec<(Hitbox, StageCursor)> {
        if !self.stage_pointer_in(window) {
            return Vec::new();
        }
        let mut cursors = Vec::new();
        let mut add = |rect: Bounds<Pixels>, cursor| {
            if !rect.is_empty() {
                cursors.push((window.insert_hitbox(rect, HitboxBehavior::Normal), cursor));
            }
        };
        let placement = &self.surface.placement;
        for (b, rect) in drawn.iter().filter(|(b, _)| placement.float_of(b).is_none()) {
            add(*rect, StageCursor::pane(self.is_terminal_block(b)));
        }
        for d in placement.dividers.iter().filter(|d| placement.float_of(&d.before).is_none()) {
            add(d.bounds.dilate(px(2.0)), StageCursor::divider(d));
        }
        // Register each card's whole surface before its controls so even a split gap
        // covers cursors belonging to another layer.
        for f in placement.floats.iter().filter(|f| !self.surface.float_shelf.animating(&f.layer)) {
            let frame = float_drawn_bounds(f, drawn, shift);
            add(frame, StageCursor::Fixed(CursorStyle::Arrow));
            for (b, rect) in drawn.iter().filter(|(b, _)| f.blocks.contains(b)) {
                add(*rect, StageCursor::pane(self.is_terminal_block(b)));
            }
            for d in placement.dividers.iter().filter(|d| f.blocks.contains(&d.before)) {
                add(d.bounds.dilate(px(2.0)).intersect(&frame), StageCursor::divider(d));
            }
            add(header::bar(frame).intersect(&frame), StageCursor::Fixed(CursorStyle::OpenHand));
            if self.float_resize_enabled(f) {
                for (handle, region) in float_resize::regions(frame) {
                    add(region, StageCursor::Fixed(handle.cursor()));
                }
            }
            for (region, cursor) in self.float_button_cursors(frame, f) {
                add(region, StageCursor::Fixed(cursor));
            }
        }
        for morph in self.surface.float_shelf.silhouettes() {
            add(morph.bounds, StageCursor::Fixed(CursorStyle::Arrow));
        }
        for slot in self.surface.float_shelf.slots().iter().filter(|s| self.surface.float_shelf.covers(s)) {
            let cursor = if self.surface.float_shelf.hit(slot.bounds.center()).is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            };
            add(slot.bounds, StageCursor::Fixed(cursor));
        }
        cursors
    }
}
