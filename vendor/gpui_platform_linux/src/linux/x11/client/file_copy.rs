//! Outgoing XDND is separate from incoming drops and from both clipboard selections.

mod pointer;
mod protocol;
#[cfg(test)]
mod tests;
mod wire;

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use gpui::{FileDragPaths, FileDropEvent, FileDropId, PlatformInput};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event,
        xproto::{self, Window},
    },
};

use super::{X11Client, X11ClientState, X11WindowStatePtr, XcbAtoms};
use pointer::Press;
use protocol::{Action, Exchange, Position};
use wire::Endpoint;

const LIFETIME: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct FileCopy {
    press: Option<Press>,
    drag: Option<Drag>,
    timer: Option<RegistrationToken>,
}

struct Drag {
    press: Press,
    bytes: Option<Vec<u8>>,
    visit: Option<Visit>,
    expires: Instant,
}

struct Visit {
    endpoint: Endpoint,
    exchange: Exchange,
}

impl Drag {
    fn released(&self) -> bool {
        self.visit.as_ref().is_some_and(|v| v.exchange.released())
    }

    fn deadline(&self) -> Instant {
        self.visit.as_ref().and_then(|v| v.exchange.deadline()).map_or(self.expires, |d| d.min(self.expires))
    }

    fn motion(&mut self, state: &X11ClientState, position: Position, now: Instant) -> Result<()> {
        let target = wire::target_at(state, self.press.root, position)?;
        if self.visit.as_ref().map(|v| v.endpoint.target) != target {
            self.visit = None;
            if let Some(target) = target {
                self.visit = Some(Visit {
                    endpoint: Endpoint::open(state, self.press.window, target, position)?,
                    exchange: Exchange::new(position, now),
                });
            }
        } else if let Some(visit) = self.visit.as_mut() {
            let action = visit.exchange.motion(position, now);
            visit.apply(state, self.press.root, action)?;
        }
        Ok(())
    }

    // None retires the gesture on both normal completion and cancellation.
    fn event(&mut self, state: &X11ClientState, event: &Event, sequence: u64, now: Instant) -> Option<()> {
        let atoms = &state.atoms;
        let source = self.press.window;
        let released = self.released();
        if now >= self.deadline() || !state.copy_window_ready(source, released) {
            return None;
        }
        match event {
            Event::XinputMotion(e) if !released => {
                let position = self.press.position(e)?;
                self.motion(state, position, now).ok()?;
            }
            Event::XinputButtonRelease(e) => {
                if released || e.detail != 1 {
                    return None;
                }
                let position = self.press.position(e)?;
                let visit = self.visit.as_mut()?;
                let action = visit.exchange.release(position, now);
                if action == Action::Wait
                    && wire::target_at(state, self.press.root, position).ok()? != Some(visit.endpoint.target)
                {
                    return None;
                }
                visit.apply(state, self.press.root, action).ok()?;
            }
            Event::ClientMessage(e) => {
                let Some(visit) = &mut self.visit else { return Some(()) };
                if sequence >= visit.endpoint.last_sent
                    && protocol::reply_from(e, visit.endpoint.owner, visit.endpoint.target.window)
                {
                    if e.type_ == atoms.XdndStatus {
                        let action = visit.exchange.status(protocol::accepts_copy(e, atoms.XdndActionCopy), now);
                        visit.apply(state, self.press.root, action).ok()?;
                    } else if e.type_ == atoms.XdndFinished {
                        return None;
                    }
                }
            }
            Event::SelectionClear(e)
                if e.selection == atoms.XdndSelection
                    && self.visit.as_ref().is_some_and(|v| v.endpoint.owner == e.owner) =>
            {
                return None;
            }
            Event::UnmapNotify(e) if self.includes(e.window) => return None,
            Event::DestroyNotify(e) if self.includes(e.window) => return None,
            Event::FocusOut(e) if !released && e.event == source => return None,
            Event::XinputDeviceChanged(e) if self.press.changed(e) => return None,
            Event::XinputHierarchy(_) | Event::KeyPress(_) | Event::XinputButtonPress(_) => return None,
            _ => {}
        }
        Some(())
    }

    fn includes(&self, window: Window) -> bool {
        window == self.press.window
            || self.visit.as_ref().is_some_and(|v| window == v.endpoint.owner || window == v.endpoint.target.window)
    }

    fn request(
        &mut self,
        state: &X11ClientState,
        request: &xproto::SelectionRequestEvent,
        sequence: u64,
    ) -> Result<bool> {
        let deadline = self.deadline();
        ensure!(Instant::now() < deadline && state.copy_window_ready(self.press.window, self.released()));
        let Some(visit) = &self.visit else { return Ok(false) };
        // A hover conversion can already be queued with the same millisecond timestamp as release.
        if sequence < visit.endpoint.last_sent {
            return Ok(false);
        }
        let atoms = &state.atoms;
        let Some(bytes) = protocol::take_payload(
            &mut self.bytes,
            request,
            visit.endpoint.owner,
            visit.endpoint.target.window,
            atoms.XdndSelection,
            atoms.TextUriList,
            visit.exchange.drop_time(),
        ) else {
            return Ok(false);
        };
        visit.endpoint.deliver(atoms, request, &bytes, deadline)?;
        Ok(true)
    }
}

impl Visit {
    fn apply(&mut self, state: &X11ClientState, root: Window, action: Action) -> Result<()> {
        match action {
            Action::Wait => Ok(()),
            Action::Cancel => anyhow::bail!("refused"),
            Action::Position(point) => self.endpoint.position(&state.atoms, point),
            Action::Drop(point) => {
                ensure!(wire::target_at(state, root, point)? == Some(self.endpoint.target));
                self.endpoint.drop_at(&state.atoms, point)
            }
        }
    }
}

type End = (X11WindowStatePtr, FileDropId);

fn notify_end(end: Option<End>) {
    if let Some((window, id)) = end {
        window.handle_input(PlatformInput::FileDrop(FileDropEvent::CopyEnded { id }));
    }
}

impl X11ClientState {
    fn copy_window_ready(&self, window: Window, released: bool) -> bool {
        (released || self.keyboard_focused_window == Some(window))
            && self.xdnd_state.target_window == 0
            && self.windows.get(&window).is_some_and(|w| w.is_mapped && !w.is_blocked())
    }

    pub(crate) fn file_drag_press(&self, window: Window) -> Option<FileDropId> {
        let press = self.file_copy.press?;
        (press.window == window
            && self.copy_window_ready(window, false)
            && self.file_copy.drag.is_none()
            && press.root == self.xcb_connection.setup().roots[self.x_root_index].root
            && pointer::local(&self.xcb_connection))
        .then_some(press.id)
    }

    pub(crate) fn start_file_copy(&mut self, window: Window, id: FileDropId, paths: &FileDragPaths) -> bool {
        if self.file_drag_press(window) != Some(id) {
            return false;
        }
        let Some(press) = self.file_copy.press.take() else { return false };
        let Some(position) = press.motion else { return false };
        let Some(bytes) = protocol::payload(paths) else { return false };
        let now = Instant::now();
        let mut drag = Drag { press, bytes: Some(bytes), visit: None, expires: now + LIFETIME };
        if press.held(&self.xcb_connection).is_err() || drag.motion(self, position, now).is_err() {
            return false;
        }
        let this = self.this.clone();
        let Ok(timer) = self.loop_handle.insert_source(Timer::from_duration(TICK), move |_, _, _| {
            let Some(client) = this.get_client() else { return TimeoutAction::Drop };
            let mut state = client.0.borrow_mut();
            let Some(active) = state.file_copy.drag.as_ref().filter(|d| d.press.id == id) else {
                return TimeoutAction::Drop;
            };
            if Instant::now() < active.deadline() {
                return TimeoutAction::ToDuration(TICK);
            }
            state.file_copy.timer = None;
            let end = state.end_file_copy();
            drop(state);
            notify_end(end);
            TimeoutAction::Drop
        }) else {
            return false;
        };
        self.file_copy.timer = Some(timer);
        self.file_copy.drag = Some(drag);
        true
    }

    pub(super) fn forget_file_copy(&mut self, window: Window) {
        self.file_copy.press.take_if(|p| p.window == window);
        if self.file_copy.drag.as_ref().is_some_and(|d| d.press.window == window) {
            // GPUI retires its own copy marker when it removes the window.
            self.end_file_copy();
        }
    }

    pub(super) fn end_file_copy(&mut self) -> Option<End> {
        if let Some(timer) = self.file_copy.timer.take() {
            self.loop_handle.remove(timer);
        }
        let drag = self.file_copy.drag.take()?;
        Some((self.windows.get(&drag.press.window)?.window.clone(), drag.press.id))
    }
}

impl X11Client {
    pub(super) fn file_copy_event(&self, event: &Event, sequence: u64) -> bool {
        let mut state = self.0.borrow_mut();
        let incoming = match event {
            Event::ClientMessage(e) if e.type_ == state.atoms.XdndEnter && state.windows.contains_key(&e.window) => {
                Some(e.data.as_data32()[0])
            }
            _ => None,
        };
        let request = match event {
            Event::SelectionRequest(e) if e.selection == state.atoms.XdndSelection => Some(e),
            _ => None,
        };
        let consume = match event {
            Event::ClientMessage(e) => {
                e.type_ == state.atoms.XdndStatus
                    || e.type_ == state.atoms.XdndFinished
                    || state
                        .file_copy
                        .drag
                        .as_ref()
                        .and_then(|d| d.visit.as_ref())
                        .is_some_and(|v| incoming == Some(v.endpoint.owner))
            }
            Event::KeyPress(e) if state.file_copy.drag.is_some() => {
                state.xkb.key_get_one_sym(e.detail.into()) == xkbcommon::xkb::Keysym::Escape
            }
            _ => request.is_some(),
        };
        let mut end = None;
        if let Some(mut drag) = state.file_copy.drag.take() {
            let keep = if let Some(request) = request {
                let result = drag.request(&state, request, sequence);
                if request.response_type == xproto::SELECTION_REQUEST_EVENT {
                    wire::notify(&state.xcb_connection, request, matches!(result, Ok(true)));
                }
                result.is_ok()
            } else {
                incoming.is_none() && drag.event(&state, event, sequence, Instant::now()).is_some()
            };
            state.file_copy.drag = Some(drag);
            if !keep {
                end = state.end_file_copy();
            }
        } else if let Some(request) = request
            && request.response_type == xproto::SELECTION_REQUEST_EVENT
        {
            wire::notify(&state.xcb_connection, request, false);
        }
        if incoming.is_some() {
            state.file_copy.press = None;
        } else if state.file_copy.drag.is_none() {
            state.file_copy.track_press(event);
        }
        drop(state);
        notify_end(end);
        consume
    }
}

impl FileCopy {
    fn track_press(&mut self, event: &Event) {
        match event {
            Event::XinputButtonPress(e) => self.press = Press::new(e),
            Event::XinputMotion(e) => {
                self.press.take_if(|press| press.position(e).is_none());
            }
            Event::XinputButtonRelease(_) | Event::XinputHierarchy(_) | Event::KeyPress(_) => self.press = None,
            Event::FocusOut(e) => {
                self.press.take_if(|p| p.window == e.event);
            }
            Event::UnmapNotify(e) => {
                self.press.take_if(|p| p.window == e.window);
            }
            Event::DestroyNotify(e) => {
                self.press.take_if(|p| p.window == e.window);
            }
            Event::XinputDeviceChanged(e) => {
                self.press.take_if(|p| p.changed(e));
            }
            _ => {}
        }
    }
}
