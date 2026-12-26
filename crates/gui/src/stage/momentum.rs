//! Only a finger lift after precise local scrolling can start a coast.

use gpui_kit::{App, Pixels, ScrollEvent, TouchPhase, Window, px};
use std::time::Instant;

use super::{ScrollRoute, Workspace};
use crate::{kinetic::Flick, motion::Style, split::Placement};

#[derive(Default)]
pub(crate) struct Momentum {
    block: String,
    focus: Option<String>,
    flick: Flick,
}

impl Momentum {
    #[cfg(test)]
    pub(super) fn running(&self) -> bool {
        self.flick.running()
    }

    pub(crate) fn stop(&mut self) {
        self.flick.stop();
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
    fn momentum_allowed(&self, block: &str) -> bool {
        self.settings.scroll_momentum
            && self.motion != Style::Off
            && self.surface.window_active
            && self.surface.drag.is_none()
            && self.pending_terminal_link.is_none()
            && !self.projected(block)
            && self.pointer_write_target(block).is_some()
            && self.scroll_route_for(block) == Some(ScrollRoute::Precise)
    }

    pub(super) fn lift_finger(&mut self, event: &ScrollEvent, now: Instant) -> bool {
        if self.pane_at(event.position).as_deref() != Some(self.surface.momentum.block.as_str())
            || !self.momentum_allowed(&self.surface.momentum.block)
        {
            self.surface.momentum.stop();
            return false;
        }
        self.surface.momentum.focus = self.stage_focused_block().map(str::to_owned);
        self.surface.momentum.flick.lift(now, event.delta)
    }

    pub(super) fn advance_momentum(&mut self, placement: &Placement, window: &Window, cx: &App) {
        let momentum = &self.surface.momentum;
        if !momentum.flick.running() {
            return;
        }
        if self.stage_focused_block() != momentum.focus.as_deref()
            || placement.bounds_of(&momentum.block).is_none()
            || !self.momentum_allowed(&momentum.block)
        {
            self.surface.momentum.stop();
            return;
        }
        let Some(line_h) = self.surface.metrics.as_ref().map(|m| m.line_h.as_f32()) else {
            self.surface.momentum.stop();
            return;
        };
        let momentum = &mut self.surface.momentum;
        let delta = momentum.flick.advance(cx.background_executor().now());
        if delta != 0. {
            let Some(mut term) = self.terminals.present(&momentum.block) else {
                momentum.stop();
                return;
            };
            let position =
                |t: &crate::term::Term| Some((t.pane.terminal()?.scrollbar().ok()?.offset, t.fraction_bits()));
            let before = position(&term);
            term.smooth_scroll(delta / f64::from(line_h));
            if position(&term) == before {
                momentum.stop();
            }
        }
        if momentum.flick.running() {
            window.request_animation_frame();
        }
    }
}
