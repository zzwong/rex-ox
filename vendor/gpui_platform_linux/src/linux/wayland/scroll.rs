// Modified by the rex-ox project; see patches/README.md.

use gpui::{Point, ScrollDelta, TouchPhase, px};
use smallvec::SmallVec;
use wayland_backend::protocol::WEnum;
use wayland_client::protocol::wl_pointer::{Axis, AxisSource};

use crate::linux::SCROLL_LINES;

#[derive(Default)]
struct Frame {
    source: Option<WEnum<AxisSource>>,
    pixels: Option<Point<f32>>,
    lines: Option<Point<f32>>,
    moving: u8,
    stopped: u8,
    focus_lost: bool,
}

#[derive(Default)]
pub(super) struct PointerScroll {
    frame: Frame,
    // Raw axes, not the axes after Shift remapping. AxisStop always names a raw axis.
    active: u8,
    last_source: Option<AxisSource>,
}

pub(super) struct ScrollSample {
    pub delta: ScrollDelta,
    pub phase: TouchPhase,
    pub finger: bool,
}

fn axis_bit(axis: Axis) -> u8 {
    match axis {
        Axis::VerticalScroll => 1,
        Axis::HorizontalScroll => 2,
        _ => 0,
    }
}

fn accumulate(delta: &mut Option<Point<f32>>, axis: Axis, shift: bool, amount: f32) {
    let delta = delta.get_or_insert_with(Point::default);
    if shift || axis == Axis::HorizontalScroll {
        delta.x += amount;
    } else {
        delta.y += amount;
    }
}

impl PointerScroll {
    pub fn source(&mut self, source: WEnum<AxisSource>) {
        self.frame.source = Some(source);
    }

    pub fn axis(&mut self, axis: Axis, value: f32, shift: bool) {
        if value == 0.0 {
            return;
        }
        self.frame.moving |= axis_bit(axis);
        accumulate(&mut self.frame.pixels, axis, shift, value * -3.0);
    }

    pub fn detents(&mut self, axis: Axis, steps: f32, shift: bool) {
        accumulate(&mut self.frame.lines, axis, shift, -steps * SCROLL_LINES);
    }

    pub fn stop(&mut self, axis: Axis) {
        self.frame.stopped |= axis_bit(axis);
    }

    pub fn clear(&mut self) {
        self.frame = Frame::default();
        self.active = 0;
    }

    pub fn keyboard_focus_lost(&mut self) {
        self.active = 0;
        // A keyboard event can arrive between axis data and its pointer frame.
        // Preserve that frame's delta but do not carry its gesture across focus loss.
        self.frame.focus_lost = self.frame.source.is_some()
            || self.frame.moving != 0
            || self.frame.stopped != 0
            || self.frame.lines.is_some();
    }

    pub fn finish_frame(&mut self, deliverable: bool) -> SmallVec<[ScrollSample; 2]> {
        let frame = std::mem::take(&mut self.frame);
        let explicit = frame.source.and_then(|source| source.into_result().ok());
        // The next frame can omit its source even if this frame was blocked.
        if let Some(source) = explicit {
            self.last_source = Some(source);
        }
        if !deliverable {
            self.active = 0;
            return SmallVec::new();
        }
        let finger = explicit == Some(AxisSource::Finger);
        // An untagged frame uses the previous conversion only to choose between
        // paired wheel values. In particular, it must not drop an axis-only delta.
        let wheel = explicit == Some(AxisSource::Wheel)
            || (explicit.is_none()
                && frame.lines.is_some()
                && self.last_source.unwrap_or(AxisSource::Wheel) == AxisSource::Wheel);
        let finger_motion = finger && !frame.focus_lost && frame.moving != 0;
        let pixels = if wheel { None } else { frame.pixels };
        let delta = pixels.map(|p| ScrollDelta::Pixels(p.map(px))).or_else(|| frame.lines.map(ScrollDelta::Lines));
        let mut samples = SmallVec::new();

        if (!finger && (frame.source.is_some() || delta.is_some())) || matches!(delta, Some(ScrollDelta::Lines(_))) {
            self.active = 0;
        }
        if let Some(delta) = delta {
            let phase = if finger_motion && self.active == 0 { TouchPhase::Started } else { TouchPhase::Moved };
            if finger_motion {
                self.active |= frame.moving;
            }
            samples.push(ScrollSample { delta, phase, finger: finger_motion });
        }

        // Motion and stop can share a frame. Deliver the motion first and end
        // only when every active axis has stopped.
        if self.active != 0 {
            self.active &= !frame.stopped;
            if self.active == 0 {
                samples.push(ScrollSample {
                    delta: ScrollDelta::Pixels(Point::default()),
                    phase: TouchPhase::Ended,
                    finger: true,
                });
            }
        }
        samples
    }
}

#[cfg(test)]
mod tests;
