// Modified by the rex-ox project; see patches/README.md.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels, Point, TouchPhase, point, size};
use x11rb::protocol::{xinput, xproto};

const IDLE_MS: u32 = 120;
const IDLE: Duration = Duration::from_millis(IDLE_MS as u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScrollTarget {
    pub device: xinput::DeviceId,
    pub window: xproto::Window,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BurstId {
    pub target: ScrollTarget,
    generation: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Burst {
    pub id: BurstId,
    pub deadline: Instant,
    pub position: Point<Pixels>,
    last_xi_time: xproto::Timestamp,
}

#[derive(Default)]
pub(super) struct FingerScroll {
    pointer_windows: BTreeMap<xinput::DeviceId, PointerWindow>,
    active: Option<Burst>,
    generation: u64,
}

struct PointerWindow {
    window: xproto::Window,
    confirmed: bool,
}

impl FingerScroll {
    pub fn enter_window(&mut self, master: xinput::DeviceId, window: xproto::Window, mode: xinput::NotifyMode) {
        let confirmed = match mode {
            xinput::NotifyMode::NORMAL | xinput::NotifyMode::UNGRAB => true,
            // A grab crossing names the grab window even when the pointer is elsewhere.
            xinput::NotifyMode::GRAB | xinput::NotifyMode::PASSIVE_GRAB => false,
            _ => return,
        };
        self.pointer_windows.insert(master, PointerWindow { window, confirmed });
    }

    pub fn observe_motion(&mut self, event: &xinput::MotionEvent) {
        // A foreign grab released over its grab window sends no ungrab enter. This client
        // only takes implicit button grabs, so button-free motion confirms normal delivery.
        if let Some(target) = self.pointer_windows.get_mut(&event.deviceid)
            && !target.confirmed
            && target.window == event.event
            && event.button_mask.iter().all(|&buttons| buttons == 0)
        {
            target.confirmed = true;
        }
    }

    pub fn leave_window(&mut self, master: xinput::DeviceId, window: xproto::Window) {
        if self.pointer_windows.get(&master).is_some_and(|target| target.window == window) {
            self.forget_master(master);
        }
    }

    pub fn forget_master(&mut self, master: xinput::DeviceId) {
        self.pointer_windows.remove(&master);
    }

    pub fn forget_window(&mut self, window: xproto::Window) {
        self.pointer_windows.retain(|_, target| target.window != window);
    }

    pub fn is_over(&self, master: xinput::DeviceId, window: xproto::Window) -> bool {
        self.pointer_windows.get(&master).is_some_and(|target| target.confirmed && target.window == window)
    }

    pub fn active(&self) -> Option<Burst> {
        self.active
    }

    pub fn clear(&mut self) {
        self.active = None;
    }

    pub fn update_position(&mut self, position: Point<Pixels>) {
        if let Some(burst) = &mut self.active {
            burst.position = position;
        }
    }

    /// Accepts only nonzero smooth scroll from a known finger device.
    pub fn sample(
        &mut self,
        target: ScrollTarget,
        position: Point<Pixels>,
        xi_time: xproto::Timestamp,
        now: Instant,
    ) -> (bool, TouchPhase) {
        let previous = self.active.filter(|burst| burst.id.target == target);
        let ended = previous.is_some_and(|burst| {
            // XI timestamps distinguish queued bursts even when the GUI handles them together.
            let elapsed = xi_time.wrapping_sub(burst.last_xi_time);
            now >= burst.deadline || (IDLE_MS..(1 << 31)).contains(&elapsed)
        });
        let (id, phase) = match previous.filter(|_| !ended) {
            Some(burst) => (burst.id, TouchPhase::Moved),
            None => {
                self.generation += 1;
                (BurstId { target, generation: self.generation }, TouchPhase::Started)
            }
        };
        self.active = Some(Burst { id, deadline: now + IDLE, position, last_xi_time: xi_time });
        (ended, phase)
    }

    pub fn expire(&mut self, id: BurstId, now: Instant) -> Option<Burst> {
        if self.active.is_some_and(|burst| burst.id == id && now >= burst.deadline) { self.active.take() } else { None }
    }
}

/// Geometry as sent by X11, before GPUI adjusts its bounds for layout.
pub(super) struct ConfigureGeometry {
    native_origin: Point<i32>,
    root_origin: Option<Point<i32>>,
    size: gpui::Size<i32>,
}

impl ConfigureGeometry {
    pub fn new(x: i16, y: i16, width: u16, height: u16) -> Self {
        let origin = point(x.into(), y.into());
        Self { native_origin: origin, root_origin: Some(origin), size: size(width.into(), height.into()) }
    }

    pub fn reparent(&mut self, x: i16, y: i16) {
        self.native_origin = point(x.into(), y.into());
        self.root_origin = None;
    }

    pub fn update(&mut self, event: xproto::ConfigureNotifyEvent) -> (Bounds<i32>, bool) {
        let origin = point(event.x.into(), event.y.into());
        let size = size(event.width.into(), event.height.into());
        // A window manager's synthetic configure reports root coordinates; a
        // server configure (including a restack) reports parent-relative ones.
        let moved = if event.response_type & 0x80 != 0 {
            self.root_origin.replace(origin) != Some(origin)
        } else if self.native_origin != origin {
            self.native_origin = origin;
            self.root_origin = None;
            true
        } else {
            false
        };
        let resized = std::mem::replace(&mut self.size, size) != size;
        (Bounds { origin, size }, moved || resized)
    }
}

#[cfg(test)]
mod tests;
