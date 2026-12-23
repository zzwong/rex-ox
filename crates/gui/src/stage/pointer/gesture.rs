use super::*;

impl Workspace {
    pub(super) fn capture_sidebar_swipe(
        &mut self,
        ev: &ScrollEvent,
        finger: bool,
        stage: &Hitbox,
        window: &Window,
        cx: &App,
    ) -> bool {
        if !finger || ev.touch_phase == TouchPhase::Started {
            self.sidebar_swipe.reset();
            return false;
        }
        let claimed = self.sidebar_swipe.claimed()
            && self.sidebar_swipe_allowed(ev.modifiers, window, cx)
            && !self.pane_under(ev.position).is_some_and(|block| {
                matches!(self.scroll_route_for(block), Some(ScrollRoute::Report | ScrollRoute::Arrows))
            });
        // Once committed, the sidebar can move under the pointer. Finish
        // the same stream in capture even if chrome would take its end.
        if matches!(ev.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
            || (self.sidebar_swipe.claimed() && !claimed)
            || (self.sidebar_swipe.pending()
                && (!self.sidebar_swipe_allowed(ev.modifiers, window, cx)
                    || !self.sidebar_swipe.continues_on(self.sidebar_swipe_target(ev.position, stage, window))))
        {
            self.sidebar_swipe.reset();
        }
        claimed
    }

    pub(super) fn sidebar_swipe_sample(
        &mut self,
        ev: &ScrollEvent,
        stage: &Hitbox,
        window: &Window,
        cx: &App,
    ) -> Outcome {
        if (ev.touch_phase != TouchPhase::Started && !self.sidebar_swipe.pending())
            || !self.sidebar_swipe_allowed(ev.modifiers, window, cx)
        {
            return Outcome::Pass;
        }
        let mut swipe = std::mem::take(&mut self.sidebar_swipe);
        let target = self.sidebar_swipe_target(ev.position, stage, window);
        let outcome = swipe.sample(ev.touch_phase, ev.delta, target);
        self.sidebar_swipe = swipe;
        outcome
    }

    pub(super) fn sidebar_swipe_allowed(&self, modifiers: Modifiers, window: &Window, cx: &App) -> bool {
        !self.is_quick_terminal()
            && self.settings.toolbar_layout.has_sidebar()
            && self.settings.trackpad_gestures
            && self.sidebar_swipe.enabled(self.settings.sidebar_swipe, modifiers)
            && window.is_window_active()
            && !self.sidebar_swipe_obscured(window, cx)
    }

    pub(crate) fn sidebar_swipe_obscured(&self, window: &Window, cx: &App) -> bool {
        self.surface.drag.is_some()
            || self.sidebar_resize.is_some()
            || self.sidebar_top_press.is_some()
            || self.tab_reorder.carrying()
            || cx.has_active_drag()
            || window.has_active_prompt()
            || self.drag_obscured_by_overlay()
            || self.surface.find.is_some()
            || self.surface.copy.is_some()
            || self.rename.is_some()
            || self.surface.marked_text.is_some()
    }

    pub(super) fn sidebar_swipe_target(
        &self,
        at: Point<Pixels>,
        stage: &Hitbox,
        window: &Window,
    ) -> Option<SwipeTarget<'_>> {
        let (block, tab) = self.gesture_pane(at, stage, window)?;
        if tab.id()? != self.surface.stage_window.as_deref()?
            || self.header_at(at).is_some()
            || self.button_at(at).is_some()
            || self.resume_card_for(block)
        {
            return None;
        }
        let grid = self.surface.painted_grids.get(block)?;
        let term = self.terminals.get(block)?;
        let cell = grid.hit_cell(term, at)?;
        if !grid.clip.contains(&at)
            || !grid.link_cell_is_current(term, cell.y)
            || self.block_presentation(block).view != rex_core::block_view::View::Terminal
            || term.pane.terminal()?.selection().ok()?.is_some()
        {
            return None;
        }
        let route = self.scroll_route_for(block)?;
        matches!(route, ScrollRoute::History | ScrollRoute::Precise).then_some(SwipeTarget {
            block,
            route,
            layout: self.settings.toolbar_layout,
            open: self.sidebar_open,
        })
    }

    pub(super) fn pinch_pane(&mut self, ev: &PinchEvent, stage: &Hitbox, window: &mut Window, cx: &mut Context<Self>) {
        let mut gesture = std::mem::take(&mut self.surface.pinch_zoom);
        let pane = if self.settings.trackpad_gestures && self.surface.drag.is_none() && !cx.has_active_drag() {
            self.pinch_target(ev.position, stage, window)
        } else {
            None
        };
        let block = gesture.update(ev, pane);
        self.surface.pinch_zoom = gesture;
        if let Some(block) = block {
            self.command_on(&block, Command::Zoom, window, cx);
            cx.stop_propagation();
        }
    }

    fn pinch_target(&self, at: Point<Pixels>, stage: &Hitbox, window: &Window) -> Option<(&str, bool)> {
        let (block, _) = self.gesture_pane(at, stage, window)?;
        Some((block, self.header_allow(block).zoomed))
    }

    fn gesture_pane(
        &self,
        at: Point<Pixels>,
        stage: &Hitbox,
        window: &Window,
    ) -> Option<(&str, rex_core::view::Window<'_>)> {
        if !stage.is_hovered_at(at, window)
            || self.over_folding_toolbar(at, window)
            || self.sidebar_toggle_at(at, window).is_some()
            || self.surface.float_shelf.occludes_point(at)
        {
            return None;
        }
        let block = self.pane_under(at)?;
        // A floating card's gaps cover the panes behind it too.
        if float_resize::topmost_at(&self.surface.placement, &self.surface.painted, at, &self.surface.float_shelf)
            .is_some_and(|(f, _)| !f.blocks.iter().any(|b| b == block))
        {
            return None;
        }
        let tab = self.stage_tab()?;
        tab.blocks().any(|b| b.id() == Some(block)).then_some((block, tab))
    }
}
