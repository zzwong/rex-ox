use std::time::{Duration, Instant};

use gpui::FileDragPaths;
use http_client::Url;
use x11rb::protocol::xproto::{self, Atom, ClientMessageEvent, SelectionRequestEvent, Window};

const REPLY_LIMIT: Duration = Duration::from_secs(2);

pub(super) fn payload(paths: &FileDragPaths) -> Option<Vec<u8>> {
    // Like Wayland, text/uri-list uses the same URI for either kind of entry.
    let [(path, _)] = paths.entries() else { return None };
    let url = Url::from_file_path(path).ok()?;
    (url.as_str().len() <= 16 * 1024).then(|| format!("{url}\r\n").into_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    pub x: i16,
    pub y: i16,
    pub time: u32,
}

impl Position {
    pub fn packed(self) -> u32 {
        (u32::from(self.x as u16) << 16) | u32::from(self.y as u16)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Position(Position),
    Wait,
    Drop(Position),
    Cancel,
}

enum Phase {
    Waiting(Instant),
    Answered(bool),
    Dropped(Instant),
}

pub(super) struct Exchange {
    sent: Position,
    latest: Position,
    release: Option<Position>,
    phase: Phase,
}

impl Exchange {
    pub fn new(position: Position, now: Instant) -> Self {
        Self { sent: position, latest: position, release: None, phase: Phase::Waiting(now + REPLY_LIMIT) }
    }

    pub fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Waiting(until) | Phase::Dropped(until) => Some(until),
            Phase::Answered(_) => None,
        }
    }

    pub fn released(&self) -> bool {
        self.release.is_some()
    }

    pub fn drop_time(&self) -> Option<u32> {
        matches!(self.phase, Phase::Dropped(_)).then_some(self.release?.time)
    }

    pub fn motion(&mut self, position: Position, now: Instant) -> Action {
        if self.released() {
            return Action::Wait;
        }
        self.latest = position;
        self.advance(now)
    }

    pub fn release(&mut self, position: Position, now: Instant) -> Action {
        if self.released() || position.packed() != self.latest.packed() {
            return Action::Cancel;
        }
        self.release = Some(position);
        self.advance(now)
    }

    pub fn status(&mut self, copy: bool, now: Instant) -> Action {
        if !matches!(self.phase, Phase::Waiting(_)) {
            return if copy { Action::Wait } else { Action::Cancel };
        }
        self.phase = Phase::Answered(copy);
        self.advance(now)
    }

    // Status has no serial. Keep only one position outstanding, even if release races its reply.
    fn advance(&mut self, now: Instant) -> Action {
        let Phase::Answered(copy) = self.phase else { return Action::Wait };
        if self.sent.packed() != self.latest.packed() {
            self.sent = self.latest;
            self.phase = Phase::Waiting(now + REPLY_LIMIT);
            return Action::Position(self.sent);
        }
        let Some(release) = self.release else { return Action::Wait };
        if !copy {
            return Action::Cancel;
        }
        self.phase = Phase::Dropped(now + REPLY_LIMIT);
        Action::Drop(release)
    }
}

pub(super) fn reply_from(event: &ClientMessageEvent, owner: Window, target: Window) -> bool {
    event.format == 32 && event.window == owner && event.data.as_data32()[0] == target
}

pub(super) fn accepts_copy(event: &ClientMessageEvent, copy: Atom) -> bool {
    let [_, flags, _, _, action] = event.data.as_data32();
    flags & 1 != 0 && action == copy
}

pub(super) fn take_payload(
    payload: &mut Option<Vec<u8>>,
    request: &SelectionRequestEvent,
    owner: Window,
    selection: Atom,
    uri: Atom,
    drop_time: Option<u32>,
) -> Option<Vec<u8>> {
    payload.take_if(|_| {
        request.response_type == xproto::SELECTION_REQUEST_EVENT
            && request.owner == owner
            && request.requestor != x11rb::NONE
            && request.selection == selection
            && request.target == uri
            && request.property != x11rb::NONE
            && request.time != 0
            && Some(request.time) == drop_time
    })
}
