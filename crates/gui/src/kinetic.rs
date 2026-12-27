//! Touchpad velocity and frame-rate independent travel, in logical pixels.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use gpui_kit::{App, Global, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

mod viewport;
pub(crate) use viewport::{both, horizontal, interruptions, list, sidebar, untracked, untracked_both};
#[cfg(test)]
mod tests;

const SAMPLE: Duration = Duration::from_millis(60);
const REST: Duration = Duration::from_millis(40);
const MIN_SPEED: f64 = 160.;
const MAX_SPEED: f64 = 5400.;
const STOP_SPEED: f64 = 15.;
const DECAY: f64 = 0.235;

// An input outside a scrolling view must also interrupt it. Never route coast
// frames through the pointer dispatch tree: they belong to the original view.
#[derive(Default)]
struct Input {
    disabled: bool,
    serial: u64,
    previous_scroll: Option<u64>,
}
impl Global for Input {}

pub(crate) fn configure(enabled: bool, cx: &mut App) {
    let input = cx.default_global::<Input>();
    let disabled = !enabled;
    if input.disabled != disabled {
        input.disabled = disabled;
        interrupt(cx);
    }
}

#[cfg(test)]
pub(crate) fn configured_for_test(cx: &App) -> bool {
    !cx.global::<Input>().disabled
}

pub(crate) fn interrupt(cx: &mut App) {
    let input = cx.default_global::<Input>();
    input.previous_scroll = None;
    input.serial += 1;
}

// Capture before hit testing so a gesture over empty space also stops motion.
fn capture(event: &ScrollEvent, cx: &mut App) {
    let input = cx.default_global::<Input>();
    input.previous_scroll = (finger(event) && event.touch_phase != TouchPhase::Cancelled).then_some(input.serial);
    input.serial += 1;
}

fn serial(cx: &App) -> u64 {
    cx.try_global::<Input>().map_or(0, |input| input.serial)
}

pub(crate) fn finger(event: &ScrollEvent) -> bool {
    event.source == ScrollSource::Pointer && gpui_linux::current_scroll_is_finger()
}

#[derive(Default)]
pub(crate) struct Flick {
    samples: VecDeque<(Instant, f64)>,
    coast: Option<Coast>,
    carry: f64,
    serial: u64,
}

struct Coast {
    start: Instant,
    speed: f64,
    distance: f64,
}

impl Coast {
    fn speed_at(&self, now: Instant) -> f64 {
        self.speed * (-now.saturating_duration_since(self.start).as_secs_f64() / DECAY).exp()
    }
}

impl Flick {
    pub(crate) fn stop(&mut self) {
        self.samples.clear();
        self.coast = None;
        self.carry = 0.;
    }

    pub(crate) fn running(&self) -> bool {
        self.coast.is_some()
    }

    pub(crate) fn sample(&mut self, delta: f64, phase: TouchPhase, now: Instant) {
        if !delta.is_finite() || phase == TouchPhase::Cancelled {
            self.stop();
            return;
        }
        if phase == TouchPhase::Started || self.running() {
            self.samples.clear();
            self.carry = self.coast.take().map_or(0., |coast| coast.speed_at(now));
        }
        if delta == 0. {
            return;
        }
        if self.samples.back().is_some_and(|&(at, last)| now.duration_since(at) > REST || last * delta < 0.) {
            self.stop();
        }
        if self.carry * delta < 0. {
            self.carry = 0.;
        }
        self.samples.push_back((now, delta));
        while self.samples.front().is_some_and(|(at, _)| now.duration_since(*at) > SAMPLE) {
            self.samples.pop_front();
        }
    }

    pub(crate) fn lift(&mut self, now: Instant, delta: ScrollDelta) -> bool {
        let Some(&(last, _)) = self.samples.back() else { return false };
        // XInput2 has no axis_stop. The Linux backend ends confirmed finger
        // bursts after 120 ms of silence, unlike Wayland's explicit lift.
        let rest = match delta {
            ScrollDelta::Pixels(_) => REST,
            ScrollDelta::Lines(_) => Duration::from_millis(160),
        };
        let span = last.duration_since(self.samples[0].0).as_secs_f64();
        let count = self.samples.len() as f64;
        let interval = (span / (count - 1.).max(1.)).clamp(0.004, 0.016);
        let distance = self.samples.drain(..).map(|(_, dy)| dy).sum::<f64>();
        let mut speed = distance / (span + interval).max(0.032);
        let carry = std::mem::take(&mut self.carry);
        if now.duration_since(last) > rest || speed.abs() < MIN_SPEED {
            return false;
        }
        // A deliberate second flick builds speed; a tiny correction brakes.
        speed += carry.signum() * (carry.abs() * 0.65).min(speed.abs() * 0.8);
        self.coast = Some(Coast { start: now, speed: speed.clamp(-MAX_SPEED, MAX_SPEED), distance: 0. });
        true
    }

    pub(crate) fn advance(&mut self, now: Instant) -> f64 {
        let Some(coast) = self.coast.as_mut() else { return 0. };
        let speed = coast.speed_at(now);
        // Integrate from launch, not from the last repaint. A late frame
        // must not make a flick shorter or extend its lifetime.
        let distance = DECAY * (coast.speed - speed.signum() * speed.abs().max(STOP_SPEED));
        let travel = distance - coast.distance;
        coast.distance = distance;
        if speed.abs() <= STOP_SPEED {
            self.coast = None;
        }
        travel
    }

    pub(crate) fn input(&mut self, event: &ScrollEvent, pixels: f32, cx: &mut App) -> bool {
        if !finger(event) || !enabled(cx) {
            self.stop();
            return false;
        }
        if cx.try_global::<Input>().is_some_and(|input| input.previous_scroll != Some(self.serial)) {
            self.stop();
        }
        self.serial = serial(cx);
        let now = cx.background_executor().now();
        if event.touch_phase == TouchPhase::Ended {
            return self.lift(now, event.delta);
        }
        self.sample(pixels.into(), event.touch_phase, now);
        false
    }

    pub(crate) fn step(&mut self, cx: &App) -> f32 {
        if self.serial != serial(cx) || !enabled(cx) {
            self.stop();
        }
        self.advance(cx.background_executor().now()) as f32
    }
}

fn enabled(cx: &App) -> bool {
    !cx.reduce_motion() && !cx.try_global::<Input>().is_some_and(|input| input.disabled)
}
