//! A finger lift can move local history, never program input.

use gpui_kit::{App, Context, Pixels, ScrollEvent, TouchPhase, Window, px};
use std::time::Instant;

use super::{ScrollRoute, Workspace};
use crate::{kinetic::Flick, motion::Style, split::Placement};

#[derive(Default)]
pub(crate) struct Momentum {
    block: String,
    focus: Option<String>,
    flick: Flick,
    presenter_rows: f64,
    frame_pending: bool,
}

impl Momentum {
    #[cfg(test)]
    pub(super) fn running(&self) -> bool {
        self.flick.running()
    }

    pub(crate) fn stop(&mut self) {
        self.flick.stop();
        self.presenter_rows = 0.;
    }

    pub(super) fn interrupt(&mut self, event: &ScrollEvent, finger: bool, now: Instant) {
        let d = event.delta.pixel_delta(px(1.));
        if !finger || event.touch_phase == TouchPhase::Cancelled || d.x.abs() > d.y.abs() {
            self.stop();
        } else if event.touch_phase == TouchPhase::Started
            || (self.flick.running() && event.touch_phase == TouchPhase::Moved)
        {
            self.flick.sample(0., TouchPhase::Started, now);
        }
    }

    pub(super) fn observe(&mut self, block: &str, pixels: Pixels, now: Instant) {
        if self.block != block {
            self.stop();
            block.clone_into(&mut self.block);
        }
        self.flick.sample(pixels.as_f32().into(), TouchPhase::Moved, now);
    }
}

impl Workspace {
    pub(super) fn local_momentum_route(&self, block: &str, route: ScrollRoute) -> bool {
        if self.surface.key.allows_stage_input() {
            return route == ScrollRoute::Precise;
        }
        route == ScrollRoute::History
            && self.settings.smooth_scrolling
            && self.surface.find.is_none()
            && self.surface.copy.is_none()
            && self.surface.marked_text.is_none()
            && self
                .terminals
                .get(block)
                .and_then(|term| term.pane.terminal())
                .is_some_and(|term| term.active_screen().ok() == Some(ghostty_vt::screen::Screen::Primary))
    }

    fn momentum_allowed(&self, block: &str) -> bool {
        self.settings.scroll_momentum
            && self.motion != Style::Off
            && self.surface.window_active
            && self.surface.drag.is_none()
            && self.pending_terminal_link.is_none()
            && !self.projected(block)
            && self.pointer_write_target(block).is_some()
            && self.scroll_route_for(block).is_some_and(|route| self.local_momentum_route(block, route))
    }

    pub(super) fn lift_finger(&mut self, event: &ScrollEvent, now: Instant) -> bool {
        if self.pane_at(event.position).as_deref() != Some(self.surface.momentum.block.as_str())
            || !self.momentum_allowed(&self.surface.momentum.block)
        {
            self.surface.momentum.stop();
            return false;
        }
        self.surface.momentum.focus = self.stage_focused_block().map(str::to_owned);
        self.surface.momentum.presenter_rows = 0.;
        self.surface.momentum.flick.lift(now, event.delta)
    }

    // Presenters borrow aligned display frames. Advance their own row accumulator
    // before draw, without borrowing Main's fractional edge or its resize preview.
    pub(super) fn schedule_presenter_scroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.surface.momentum.flick.running() || self.surface.momentum.frame_pending {
            return;
        }
        self.surface.momentum.frame_pending = true;
        let key = self.surface.key;
        let owner = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = key.update(&owner, cx, |ws, cx| {
                ws.surface.momentum.frame_pending = false;
                if !ws.stage_pointer_in(window) || !window.is_window_active() {
                    ws.surface.momentum.stop();
                    return;
                }
                if ws.step_history(None, cx.background_executor().now()) {
                    window.refresh();
                }
                ws.schedule_presenter_scroll(window, cx);
            });
        });
    }

    pub(super) fn advance_momentum(&mut self, placement: &Placement, window: &Window, cx: &App) {
        self.step_history(Some(placement), cx.background_executor().now());
        if self.surface.momentum.flick.running() {
            self.animate_stage_window(window);
        }
    }

    fn step_history(&mut self, layout: Option<&Placement>, now: Instant) -> bool {
        let momentum = &self.surface.momentum;
        if !momentum.flick.running() {
            return false;
        }
        let aligned = !self.surface.key.allows_stage_input();
        if self.stage_focused_block() != momentum.focus.as_deref()
            || layout.unwrap_or(&self.surface.placement).bounds_of(&momentum.block).is_none()
            || !self.momentum_allowed(&momentum.block)
        {
            self.surface.momentum.stop();
            return false;
        }
        let Some(line_h) = self.surface.metrics.as_ref().map(|m| m.line_h.as_f32()) else {
            self.surface.momentum.stop();
            return false;
        };
        let momentum = &mut self.surface.momentum;
        let delta = momentum.flick.advance(now) / f64::from(line_h);
        if delta == 0. {
            return false;
        }
        let Some(mut term) = self.terminals.present(&momentum.block) else {
            momentum.stop();
            return false;
        };
        let position = |t: &crate::term::Term| Some((t.pane.terminal()?.scrollbar().ok()?.offset, t.fraction_bits()));
        let before = position(&term);
        if aligned {
            momentum.presenter_rows += delta;
            let rows = momentum.presenter_rows.trunc() as isize;
            if rows == 0 {
                return false;
            }
            momentum.presenter_rows -= rows as f64;
            term.scroll_rows(-rows);
        } else {
            term.smooth_scroll(delta);
        }
        if position(&term) == before {
            momentum.stop();
            return false;
        }
        if aligned {
            term.refresh();
        }
        true
    }
}
