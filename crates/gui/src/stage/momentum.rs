//! Only a finger lift after precise local scrolling can start a coast.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use gpui_kit::{App, ScrollDelta, ScrollEvent, TouchPhase, Window};

use super::{ScrollRoute, Workspace};
use crate::{motion::Style, split::Placement};

const SAMPLE_WINDOW: Duration = Duration::from_millis(50);
const REST: Duration = Duration::from_millis(40);
const MIN_ROWS_PER_SECOND: f64 = 20.0;
const MAX_ROWS_PER_SECOND: f64 = 60.0;
const DECAY_SECONDS: f64 = 0.08;
const DURATION: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct Momentum {
    block: String,
    samples: VecDeque<(Instant, f32)>,
    coast: Option<Coast>,
}

struct Coast {
    focus: Option<String>,
    start: Instant,
    speed: f64,
    distance: f64,
}

impl Momentum {
    #[cfg(test)]
    pub(super) fn running(&self) -> bool {
        self.coast.is_some()
    }

    pub(crate) fn stop(&mut self) {
        self.samples.clear();
        self.coast = None;
    }

    pub(super) fn interrupt(&mut self, event: &ScrollEvent, finger: bool) {
        self.coast = None;
        if !finger
            || matches!(event.touch_phase, TouchPhase::Started | TouchPhase::Cancelled)
            || !matches!(event.delta, ScrollDelta::Pixels(p) if p.x.abs() <= p.y.abs())
        {
            self.samples.clear();
        }
    }

    pub(super) fn observe(&mut self, block: &str, rows: f32, now: Instant) {
        if self.block != block || self.samples.back().is_some_and(|(_, last)| last.signum() != rows.signum()) {
            self.samples.clear();
            block.clone_into(&mut self.block);
        }
        self.samples.push_back((now, rows));
        while self.samples.front().is_some_and(|(at, _)| now.duration_since(*at) > SAMPLE_WINDOW) {
            self.samples.pop_front();
        }
    }

    fn launch_speed(&self, now: Instant) -> Option<f64> {
        if now.duration_since(self.samples.back()?.0) > REST {
            return None;
        }
        let rows: f64 = self
            .samples
            .iter()
            .filter(|(at, _)| now.duration_since(*at) <= SAMPLE_WINDOW)
            .map(|(_, rows)| f64::from(*rows))
            .sum();
        let speed = rows / SAMPLE_WINDOW.as_secs_f64();
        (speed.abs() >= MIN_ROWS_PER_SECOND).then_some(speed.clamp(-MAX_ROWS_PER_SECOND, MAX_ROWS_PER_SECOND))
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
        let momentum = &mut self.surface.momentum;
        let speed = momentum.launch_speed(now);
        momentum.samples.clear();
        let Some(speed) = speed else { return false };
        let Some(block) = self.pane_at(event.position) else { return false };
        if self.surface.momentum.block != block || !self.momentum_allowed(&block) {
            return false;
        }
        self.surface.momentum.coast =
            Some(Coast { focus: self.stage_focused_block().map(str::to_owned), start: now, speed, distance: 0.0 });
        true
    }

    pub(super) fn advance_momentum(&mut self, placement: &Placement, window: &Window, cx: &App) {
        let Some(mut coast) = self.surface.momentum.coast.take() else { return };
        let block = &self.surface.momentum.block;
        if self.stage_focused_block() != coast.focus.as_deref()
            || placement.bounds_of(block).is_none()
            || !self.momentum_allowed(block)
        {
            return;
        }
        let elapsed = cx.background_executor().now().duration_since(coast.start);
        // Integrating the decay bounds travel below five rows regardless of the frame rate.
        let decay = (-elapsed.min(DURATION).as_secs_f64() / DECAY_SECONDS).exp();
        let distance = coast.speed * DECAY_SECONDS * (1.0 - decay);
        let delta = distance - coast.distance;
        if delta != 0.0 {
            let Some(mut term) = self.terminals.present(block) else { return };
            let position =
                |t: &crate::term::Term| Some((t.pane.terminal()?.scrollbar().ok()?.offset, t.fraction_bits()));
            let before = position(&term);
            term.smooth_scroll(delta);
            if position(&term) == before {
                return;
            }
            coast.distance = distance;
        }
        if elapsed < DURATION && coast.speed.abs() * decay >= 2.0 {
            self.surface.momentum.coast = Some(coast);
            window.request_animation_frame();
        }
    }
}
