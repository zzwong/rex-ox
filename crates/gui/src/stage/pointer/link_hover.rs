use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkHoverCell {
    revision: LinkViewRevision,
    cell: (u16, u16),
    trailing: bool,
    policy: crate::settings::CustomSchemes,
}

impl Workspace {
    fn link_hover_cell(&self, at: Point<Pixels>, just_painted: bool) -> Option<(&str, &Term, LinkHoverCell)> {
        let block = self.pane_under(at)?;
        let grid = *self.surface.painted_grids.get(block)?;
        let term = self.terminals.get(block)?;
        let trailing = grid.fraction > 0.0;
        let cell = if just_painted && trailing { grid.fractional_cell(at) } else { grid.hit_cell(term, at) }?;
        let cell = (u16::try_from(cell.x).ok()?, u16::try_from(cell.y).ok()?);
        Some((
            block,
            term,
            LinkHoverCell { revision: term.link_view_revision(), cell, trailing, policy: self.settings.custom_schemes },
        ))
    }

    /// Lights the link under the pointer when link handling allows it, so a
    /// plain hover or drag in Ctrl+Click / Off mode still selects text.
    pub fn hover_link(&mut self, at: Option<Point<Pixels>>, ctrl: bool, cx: &mut Context<Self>) {
        let pointer_moved = std::mem::replace(&mut self.surface.link_pointer, at) != at;
        let ctrl_changed = std::mem::replace(&mut self.surface.link_ctrl, ctrl) != ctrl;
        if self.update_link_hover(at, ctrl, false)
            || ((ctrl_changed || (ctrl && pointer_moved))
                && self.surface.hovered_link.as_ref().is_some_and(|h| h.site.is_some()))
        {
            self.redraw_entered_stage(cx);
        }
    }

    pub(in crate::stage) fn update_link_hover(
        &mut self,
        at: Option<Point<Pixels>>,
        ctrl: bool,
        just_painted: bool,
    ) -> bool {
        let active = links::hover_active(self.settings.link_handling, ctrl)
            && (!self.surface.key.allows_stage_input() || self.pending_terminal_link.is_none());
        let hit = at
            .filter(|&p| active && self.surface.drag.is_none() && !self.surface.float_shelf.occludes_point(p))
            .and_then(|p| self.link_hover_cell(p, just_painted));
        let key = hit.as_ref().map(|&(_, _, cell)| cell);
        if key == self.surface.link_hover_key {
            return false;
        }
        let found = hit.and_then(|(block, term, cell)| {
            let (x, y) = cell.cell;
            let (rows, url, site) = links::hover_in_view(term.pane.terminal()?, x, y, cell.policy, cell.trailing)?;
            Some((block.to_owned(), rows, url, site))
        });
        self.surface.link_hover_key = key;
        match (&mut self.surface.hovered_link, found) {
            (Some(h), Some((block, rows, url, site)))
                if h.block == block && h.rows == rows && h.url == url && h.site == site =>
            {
                false
            }
            (None, None) => false,
            (hovered, found) => {
                *hovered =
                    found.map(|(block, rows, url, site)| Hover { block, rows, url, since: Instant::now(), site });
                true
            }
        }
    }
}

pub struct SelectionClick {
    view: GridView,
    original: (u16, u16),
    rebased: (u16, u16),
    row: TrackedGridRef,
    pub(super) url: String,
}

impl SelectionClick {
    pub(super) fn capture(t: &Term, mut view: GridView, at: PanePoint) -> Option<Self> {
        let (x, y) = (u16::try_from(at.x).ok()?, u16::try_from(at.y).ok()?);
        if !view.link_cell_is_current(t, at.y) {
            return None;
        }
        let term = t.pane.terminal()?;
        let edge = view.fraction > 0.0;
        let (_, url) = links::under_in_view(term, x, y, CustomSchemes::AskFirst, edge)?;
        if view.stamp.is_none() {
            view.stamp = Some(t.view_stamp()?);
        }
        let row = term.track_grid_ref(links::point_in_view(term, x, y, edge)?).ok()?;
        let rebased = (x, y - u16::from(y == term.rows().ok()?));
        Some(Self { view, original: (x, y), rebased, row, url })
    }

    pub(super) fn release(
        self,
        t: &Term,
        grid: GridView,
        at: Point<Pixels>,
    ) -> Option<(PanePoint, Option<Projection>)> {
        let fractional = self.view.fraction > 0.0;
        let p = if fractional { self.view.fractional_cell(at)? } else { self.view.cell(at, false) };
        if (i32::from(self.original.0), i32::from(self.original.1)) != (p.x, p.y)
            || (grid.origin, grid.clip, grid.cell_w, grid.line_h)
                != (self.view.origin, self.view.clip, self.view.cell_w, self.view.line_h)
        {
            return None;
        }
        let stamp = t.view_stamp()?;
        let pressed = self.view.stamp?;
        if !pressed.same_screen_geometry(stamp)
            || (!fractional && (!self.view.link_view?.same_local_viewport(t) || !grid.link_cell_is_current(t, p.y)))
        {
            return None;
        }
        let term = t.pane.terminal()?;
        let pos = self.row.point(PointSpace::Viewport).ok()??;
        let (x, y) = self.rebased;
        if pos.x != x || pos.y != u32::from(y) || self.row.snapshot(term).ok()?.is_none() {
            return None;
        }
        let projection = fractional.then_some(Projection { stamp, advanced: y != self.original.1 });
        let (_, url) = match projection {
            Some(view) => view.under(term, self.original.0, self.original.1, CustomSchemes::AskFirst),
            None => links::under(term, x, y, CustomSchemes::AskFirst),
        }?;
        (url == self.url).then_some((p, projection))
    }
}
