//! Reads the host terminal's input and parses it into events.
//!
//! crossterm's parser drops the physical key that the kitty keyboard protocol
//! reports, reads an OSC reply as alt+] followed by keys, and buffers an
//! unknown `CSI ?` report until a `u` or `c` arrives, swallowing the keys
//! after it. So the client parses input itself, into crossterm's event types.

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tokio::sync::mpsc;

mod buffered;
mod negotiation;
use buffered::BufferedInput;
pub use negotiation::StartupInput;
use negotiation::{FRAME_IDLE, Frame, frame};

#[derive(Debug, PartialEq)]
pub enum Input {
    Key(KeyEvent, KeyInfo),
    /// Mouse, paste, and focus events.
    Event(Event),
    PasteTooLarge,
    /// An OSC reply, such as a color, without its `ESC ]` and terminator.
    Osc(String),
    /// The reply to the primary device attributes query. Every terminal
    /// answers it, so it marks the end of the replies to earlier queries.
    Attributes,
    /// The host terminal switched between light and dark (mode 2031).
    SchemeChanged,
}

/// What the kitty keyboard protocol adds to a key event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyInfo {
    /// The host's key identity before applying Shift, locks, or typed text.
    pub kitty_code: Option<u32>,
    /// The physical key, as the character it types unshifted on a US
    /// keyboard.
    pub physical: Option<char>,
    /// What the key types without shift in the current layout.
    pub unshifted: Option<char>,
    /// The text the key typed.
    pub text: Option<String>,
}

/// How long an incomplete escape sequence waits for the rest of it. After
/// that, a lone ESC is the escape key.
const ESC_TIMEOUT: Duration = Duration::from_millis(50);
/// A lone ESC waits less: a key typed quickly after the escape key would
/// otherwise join it as alt and the key.
const LONE_ESC_TIMEOUT: Duration = Duration::from_millis(10);
/// How long after a query its replies may still be arriving.
const REPLY_WINDOW: Duration = Duration::from_secs(2);
const READ_BYTES: usize = 4096;
const MAX_CONTROL_BYTES: usize = 4096;
const MAX_PASTE_BYTES: usize = rex_core::paste::TEXT_DROP_LIMIT;
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
// At most 16 MiB of paste text can wait for the app, matching the core's
// busy-lane budget. One read can also be waiting in the reader.
const QUEUE_EVENTS: usize = (16 << 20) / MAX_PASTE_BYTES;

static CLOCK: OnceLock<Instant> = OnceLock::new();
/// Until when, in milliseconds on `CLOCK`, replies to a query may arrive.
static REPLIES_UNTIL: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Says that the client just sent a query. Until its replies are in, an
/// `ESC ]` that stops partway is a reply still arriving, not alt and `]`.
pub fn expect_replies() {
    REPLIES_UNTIL.store(now_ms() + REPLY_WINDOW.as_millis() as u64, Ordering::Relaxed);
}

fn reply_deadline() -> Option<Instant> {
    CLOCK.get().map(|start| *start + Duration::from_millis(REPLIES_UNTIL.load(Ordering::Relaxed)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputTarget {
    Pane(Option<u64>),
    Layout { connection: u64, epoch: u64 },
    OpenReview { connection: u64, offer: u64 },
    Ports { connection: u64, picker: u64, rows: u64 },
    ScriptQuestion(u64),
    CloseSession(u64),
    ConfirmPaste(u64),
    SessionPicker { id: u64, paint: u64, connection: Option<u64> },
    NewSessionPrompt { picker: u64, connection: u64 },
    PanePicker { id: u64, stamp: u64 },
    Discard,
}

impl Default for InputTarget {
    fn default() -> Self {
        Self::Pane(None)
    }
}

impl InputTarget {
    pub fn is_pane(self) -> bool {
        matches!(self, Self::Pane(_) | Self::Layout { .. } | Self::OpenReview { .. })
    }

    pub fn connection(self) -> Option<u64> {
        match self {
            Self::Pane(connection) | Self::SessionPicker { connection, .. } => connection,
            Self::Layout { connection, .. }
            | Self::OpenReview { connection, .. }
            | Self::NewSessionPrompt { connection, .. } => Some(connection),
            _ => None,
        }
    }

    pub fn layout_epoch(self) -> Option<u64> {
        match self {
            Self::Layout { epoch, .. } => Some(epoch),
            _ => None,
        }
    }

    pub fn same_ports_picker(self, other: Self) -> bool {
        matches!((self, other),
            (Self::Ports { connection: a, picker: p, .. }, Self::Ports { connection: b, picker: q, .. })
                if a == b && p == q)
    }

    fn shared(self, other: Self) -> Self {
        match (self, other) {
            (a, b) if a == b => a,
            (a, b) if a.is_pane() && b.is_pane() => Self::Pane(a.connection().filter(|id| Some(*id) == b.connection())),
            (Self::SessionPicker { id: a, .. }, Self::SessionPicker { id: b, .. }) if a == b => {
                // Editing can cross a repaint, but confirmation needs its painted row.
                Self::SessionPicker { id: a, paint: 0, connection: None }
            }
            (Self::SessionPicker { id, .. }, Self::NewSessionPrompt { picker, .. }) if id == picker => {
                // Keep label typeahead without giving it the prompt's confirmation target.
                Self::SessionPicker { id, paint: 0, connection: None }
            }
            (a @ Self::PanePicker { id, .. }, Self::PanePicker { id: next, .. }) if id == next => a,
            // A repaint can change the rows without changing which picker Escape dismisses.
            (a, b) if a.same_ports_picker(b) => a,
            _ => Self::Discard,
        }
    }
}

#[derive(Clone, Default)]
pub struct PaintedConnection {
    input: Option<Arc<HostInput>>,
    state: Arc<Mutex<PaintState>>,
}

struct HostInput {
    file: File,
    // Readable as long as the repaint has buffered bytes for the parser.
    wake: io::PipeReader,
    signal: io::PipeWriter,
}

#[derive(Default)]
struct PaintState {
    workspace: u64,
    target: InputTarget,
    backlog_workspace: u64,
    before_paint: BufferedInput,
    startup: StartupInput,
    draining: bool,
    buffered_target: InputTarget,
    host_blurred: bool,
    host_focus_losses: u64,
}

fn readable(file: &File) -> io::Result<bool> {
    let mut fd = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    loop {
        // SAFETY: fd describes one live descriptor.
        if unsafe { libc::poll(&mut fd, 1, 0) } >= 0 {
            return Ok(fd.revents & libc::POLLIN != 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

impl PaintedConnection {
    #[cfg(test)]
    fn with_input(file: File) -> io::Result<Self> {
        Self::with_startup_input(file, 0, None, StartupInput::default())
    }

    pub fn with_startup_input(
        file: File,
        workspace: u64,
        connection: Option<u64>,
        startup: StartupInput,
    ) -> io::Result<Self> {
        let (wake, signal) = io::pipe()?;
        // Attach or resume has a live view, but has not painted a layout yet.
        let target = InputTarget::Pane(connection);
        let state = PaintState {
            workspace,
            target,
            backlog_workspace: workspace,
            buffered_target: target,
            startup,
            ..PaintState::default()
        };
        Ok(Self { input: Some(Arc::new(HostInput { file, wake, signal })), state: Arc::new(Mutex::new(state)) })
    }

    fn take_startup(&self) -> (Parser, Vec<Received>) {
        let mut state = self.state.lock().unwrap();
        // Pending frames and completed events have the same pre-paint fence
        // as unread bytes that the first paint drained from the PTY.
        std::mem::take(&mut state.startup).into_reader(state.backlog_workspace, state.buffered_target)
    }

    pub fn get(&self) -> InputTarget {
        self.state.lock().unwrap().target
    }

    /// A focus loss invalidates an in-flight copy even if focus has returned.
    pub fn clipboard_focus(&self) -> Option<u64> {
        let state = self.state.lock().unwrap();
        (!state.host_blurred).then_some(state.host_focus_losses)
    }

    fn record_host_focus(&self, input: &Input) {
        match input {
            Input::Event(Event::FocusLost) => {
                let mut state = self.state.lock().unwrap();
                state.host_blurred = true;
                state.host_focus_losses += 1;
            }
            Input::Event(Event::FocusGained) => self.state.lock().unwrap().host_blurred = false,
            _ => {}
        }
    }

    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        if state.target.is_pane() {
            state.target = InputTarget::Pane(None);
        }
    }

    pub fn publish(&self, workspace: u64, target: InputTarget) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let previous = state.target;
        let switching_workspace = state.workspace != workspace;
        let new_review = previous != target && matches!(target, InputTarget::OpenReview { .. });
        let new_layout = previous != target && matches!(target, InputTarget::Layout { .. });
        let changed = if previous.is_pane() && target.is_pane() {
            new_review || new_layout || (target.connection().is_some() && previous.connection() != target.connection())
        } else {
            previous != target
        };
        if (switching_workspace || changed)
            && let Some(input) = &self.input
        {
            // Unread bytes cannot act on a target that was just drawn.
            let buffered_target =
                previous.shared(if switching_workspace || new_review { InputTarget::default() } else { target });
            let was_empty = state.before_paint.is_empty();
            let has_backlog = !was_empty || state.startup.has_input() || state.draining;
            state.buffered_target =
                if has_backlog { state.buffered_target.shared(buffered_target) } else { buffered_target };
            // A raw PTY exposes only one line-discipline buffer at a time. Read
            // through it to include bytes queued behind it before stamping new input.
            const MAX_BUFFERED: usize = 64 * 1024;
            if !has_backlog {
                state.backlog_workspace = state.workspace;
            }
            let mut buf = [0; 4096];
            state.draining = false;
            while readable(&input.file)? {
                let limit = buf.len().min(MAX_BUFFERED - state.before_paint.len());
                if limit == 0 {
                    // A continuous writer must not hold up the paint.
                    state.draining = true;
                    break;
                }
                let n = match (&input.file).read(&mut buf[..limit]) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    result => result?,
                };
                if n == 0 {
                    break;
                }
                state.before_paint.push(&buf[..n], Instant::now());
            }
            if was_empty && !state.before_paint.is_empty() {
                (&input.signal).write_all(&[1])?;
            }
        }
        state.workspace = workspace;
        state.target = target;
        Ok(())
    }

    fn read_ready(&self, buf: &mut [u8]) -> io::Result<(usize, u64, InputTarget, Instant)> {
        let input = self.input.as_ref().expect("the input reader has a terminal");
        let mut state = self.state.lock().unwrap();
        if let Some((n, arrival)) = state.before_paint.read(buf) {
            if state.before_paint.is_empty() {
                (&input.wake).read_exact(&mut [0])?;
            }
            return Ok((n, state.backlog_workspace, state.buffered_target, arrival));
        }
        let n = (&input.file).read(buf)?;
        let at = Instant::now();
        if state.draining {
            state.draining = readable(&input.file)?;
            return Ok((n, state.backlog_workspace, state.buffered_target, at));
        }
        Ok((n, state.workspace, state.target, at))
    }
}

#[derive(Debug, PartialEq)]
pub struct Received {
    pub input: Input,
    pub workspace: u64,
    pub target: InputTarget,
}

pub struct Reader {
    rx: mpsc::Receiver<Received>,
    stop: Option<io::PipeWriter>,
    worker: Option<JoinHandle<()>>,
}

impl Reader {
    pub fn spawn(painted: PaintedConnection) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel(QUEUE_EVENTS);
        let (wake, stop) = io::pipe()?;
        let worker = std::thread::Builder::new().spawn(move || read_input(painted, tx, wake))?;
        Ok(Self { rx, stop: Some(stop), worker: Some(worker) })
    }

    pub async fn recv(&mut self) -> Option<Received> {
        self.rx.recv().await
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // The reader must release stdin before the shell owns it or a fresh
        // negotiation starts. Closing the pipe wakes it even without input.
        // Closing the queue also wakes a reader blocked while sending.
        self.rx.close();
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read_input(painted: PaintedConnection, tx: mpsc::Sender<Received>, stop: io::PipeReader) {
    let input = painted.input.as_ref().expect("the input reader has a terminal");
    let mut fds = [input.file.as_raw_fd(), input.wake.as_raw_fd(), stop.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let (mut parser, mut out) = painted.take_startup();
    loop {
        // Clipboard replies can reach the app while the input queue is full.
        for ev in &out {
            painted.record_host_focus(&ev.input);
        }
        // Stop reading the PTY until there is room. Each event keeps
        // the stamp it had when its bytes were read.
        for ev in out.drain(..) {
            if tx.blocking_send(ev).is_err() {
                return;
            }
        }
        // SAFETY: the descriptors stay open for the lifetime of this reader.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, parser.poll_timeout(Instant::now())) };
        match ready {
            0 => parser.expire(Instant::now(), &mut out),
            n if n < 0 => {
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    return;
                }
            }
            _ => {
                if fds[2].revents != 0 || (fds[1].revents == 0 && fds[0].revents & libc::POLLIN == 0) {
                    return;
                }
                let mut buf = [0u8; READ_BYTES];
                match painted.read_ready(&mut buf) {
                    Ok((0, _, _, _)) => return,
                    Ok((n, workspace, target, at)) => {
                        parser.set_workspace(workspace);
                        parser.push_at(&buf[..n], at, target, |_| false, &mut out);
                    }
                    // A repaint can drain the PTY while the reader waits for the paint lock.
                    Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => continue,
                    Err(_) => return,
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Parser {
    workspace: u64,
    buf: Vec<u8>,
    start: usize,
    stamps: VecDeque<(usize, u64, InputTarget)>,
    paste: Option<Paste>,
    discarding: Option<Control>,
    waiting_reply: bool,
    read_at: Option<Instant>,
    negotiation_until: Option<Instant>,
    // The original key boundary, if a slow continuation could still be a frame.
    paused_at: Option<usize>,
    // Escape may have fired or the workspace changed before the rest
    // of an opening marker arrives. Only its exact suffix still counts.
    opening: Option<Opening>,
    /// Replies to a query may still be arriving.
    pub expecting: bool,
}

struct Opening {
    matched: usize,
    target: InputTarget,
}

struct Paste {
    // Once rejected, keep looking for the end marker without saving payload.
    bytes: Option<Vec<u8>>,
    target: InputTarget,
}

#[derive(Clone, Copy)]
enum Control {
    Csi,
    String,
}

enum Step {
    /// Bytes used, and the event they made, if any.
    Done(usize, Option<Input>),
    /// `CSI 200 ~`, after which everything up to `CSI 201 ~` is pasted.
    PasteStart(usize),
    Incomplete,
}

impl Parser {
    fn set_workspace(&mut self, workspace: u64) {
        if workspace == self.workspace {
            return;
        }
        // Keep framing so a split arrow, mouse report or key release cannot
        // turn into literal typing on the new pane. Each event keeps the
        // generation of its first byte. Paste payloads never cross generations.
        self.workspace = workspace;
        if let Some(paste) = &mut self.paste {
            paste.bytes = None;
        }
        if let Some(prefix) = &mut self.opening {
            prefix.target = InputTarget::Discard;
        }
    }

    fn opening_has_digit(&self) -> bool {
        self.opening.as_ref().is_some_and(|prefix| prefix.matched + self.buf.len() >= 3)
    }

    fn utf8_prefix(bytes: &[u8]) -> bool {
        matches!(bytes, [0x80..=0xff, ..] | [0x1b, 0x80..=0xff, ..])
    }

    fn escape_timeout(&self) -> Option<Duration> {
        if self.paste.is_some() || self.opening_has_digit() {
            return None;
        }
        match (self.discarding, self.buf.as_slice()) {
            (None, []) => None,
            (None, _) if self.opening.is_some() => Some(FRAME_IDLE),
            (None, [0x1b]) => Some(LONE_ESC_TIMEOUT),
            // An unfinished UTF-8 scalar needs at most three more bytes.
            // Invalid continuations leave the next key for plain_key.
            (None, bytes) if Self::utf8_prefix(bytes) => None,
            _ => Some(ESC_TIMEOUT),
        }
    }

    fn paste_prefix(&self) -> bool {
        self.discarding.is_none() && self.buf.len() >= 3 && PASTE_START.starts_with(&self.buf)
    }

    fn frame_grace(&self, at: Instant) -> bool {
        self.paused_at.is_some()
            || self.buf == b"\x1b["
            || (self.negotiation_until.is_some_and(|until| at <= until)
                && self.discarding.is_none()
                && frame(&self.buf) == Frame::Pending)
    }

    fn idle_deadline(&self) -> Option<Instant> {
        let at = self.read_at?;
        // Once the first digit arrives, keep at most five bytes until a
        // read confirms or rules out paste, even after an earlier pause.
        if self.paste_prefix() {
            return None;
        }
        let short = self.escape_timeout()?;
        let deadline = at + if self.frame_grace(at) { FRAME_IDLE } else { short };
        // A partial string from a live query is discarded when that query's
        // reply window closes, not interpreted as an Alt key.
        Some(if self.waiting_reply { reply_deadline().map_or(deadline, |end| end.max(deadline)) } else { deadline })
    }

    fn poll_timeout(&self, now: Instant) -> libc::c_int {
        self.idle_deadline().map_or(-1, |at| at.saturating_duration_since(now).as_nanos().div_ceil(1_000_000) as _)
    }

    fn expire(&mut self, now: Instant, out: &mut Vec<Received>) {
        if self.idle_deadline().is_some_and(|end| now >= end) {
            self.expecting = false;
            self.flush(out);
        }
    }

    fn push_at(
        &mut self,
        bytes: &[u8],
        at: Instant,
        target: InputTarget,
        intercept: impl FnMut(&[u8]) -> bool,
        out: &mut Vec<Received>,
    ) {
        self.expecting = reply_deadline().is_some_and(|deadline| at < deadline);
        if let Some(previous) = self.read_at {
            let gap = at.duration_since(previous);
            let key_pause = self.escape_timeout().is_some_and(|timeout| gap >= timeout);
            if key_pause || self.paused_at.is_some() {
                let next = if self.paste_prefix() || (gap < FRAME_IDLE && self.frame_grace(previous)) {
                    let limit = bytes.len().min(MAX_CONTROL_BYTES - self.buf.len());
                    frame(&[&self.buf, &bytes[..limit]].concat())
                } else {
                    Frame::Other
                };
                match next {
                    Frame::Pending => {
                        self.paused_at.get_or_insert(self.buf.len());
                    }
                    Frame::Complete => self.paused_at = None,
                    Frame::Other => {
                        self.resolve_pause(out);
                        if key_pause {
                            self.flush(out);
                        }
                    }
                }
            }
            if gap >= FRAME_IDLE && !self.opening_has_digit() {
                self.opening = None;
            }
        }
        self.read_at = Some(at);
        self.push_with(bytes, target, intercept, out);
    }

    #[cfg(test)]
    pub fn push(&mut self, bytes: &[u8], target: InputTarget, out: &mut Vec<Received>) {
        self.push_with(bytes, target, |_| false, out);
    }

    fn push_with(
        &mut self,
        bytes: &[u8],
        target: InputTarget,
        mut intercept: impl FnMut(&[u8]) -> bool,
        out: &mut Vec<Received>,
    ) {
        for chunk in bytes.chunks(READ_BYTES) {
            if let Some((len, _, _)) = self
                .stamps
                .back_mut()
                .filter(|(_, generation, stamp)| *generation == self.workspace && *stamp == target)
            {
                *len += chunk.len();
            } else {
                self.stamps.push_back((chunk.len(), self.workspace, target));
            }
            self.buf.extend_from_slice(chunk);
            self.drain(out, false, &mut intercept);
            self.compact();
        }
    }

    /// Resolves input whose interpretation depends on a pause.
    pub fn flush(&mut self, out: &mut Vec<Received>) {
        self.resolve_pause(out);
        self.drain(out, true, &mut |_| false);
        self.compact();
    }

    fn resolve_pause(&mut self, out: &mut Vec<Received>) {
        if let Some(boundary) = self.paused_at.take()
            && !self.waiting_reply
        {
            self.finish_prefix(boundary, out);
            self.compact();
        }
    }

    fn finish_prefix(&mut self, len: usize, out: &mut Vec<Received>) {
        match &self.buf[self.start..self.start + len] {
            [0x1b] => {
                let (workspace, target) = self.consume(1);
                out.push(Received { input: key(KeyCode::Esc, KeyModifiers::NONE), workspace, target });
                if self.start == self.buf.len() {
                    let target = if workspace == self.workspace { target } else { InputTarget::Discard };
                    self.opening = Some(Opening { matched: 1, target });
                }
            }
            [0x1b, b'['] => self.emit(out, 2, key(KeyCode::Char('['), KeyModifiers::ALT)),
            [0x1b, c @ (b']' | b'P' | b'_' | b'^' | b'X'), ..] if !self.waiting_reply => {
                self.emit(out, 2, key(KeyCode::Char(*c as char), KeyModifiers::ALT));
            }
            _ => {
                self.consume(len);
            }
        }
    }

    fn compact(&mut self) {
        self.buf.drain(..self.start);
        self.start = 0;
    }

    fn consume(&mut self, used: usize) -> (u64, InputTarget) {
        self.start += used;
        self.waiting_reply = false;
        let mut left = used;
        let &(_, workspace, mut target) = self.stamps.front().expect("every byte has a receipt stamp");
        while left > 0 {
            let (len, _, stamp) = self.stamps.front_mut().expect("every byte has a receipt stamp");
            target = target.shared(*stamp);
            let take = left.min(*len);
            *len -= take;
            left -= take;
            if *len == 0 {
                self.stamps.pop_front();
            }
        }
        (workspace, target)
    }

    fn emit(&mut self, out: &mut Vec<Received>, used: usize, input: Input) {
        let (workspace, target) = self.consume(used);
        out.push(Received { input, workspace, target });
    }

    fn drain(&mut self, out: &mut Vec<Received>, at_end: bool, intercept: &mut impl FnMut(&[u8]) -> bool) {
        while self.start < self.buf.len() {
            if let Some(paste) = self.paste.take() {
                if !self.read_paste(paste, out) {
                    return;
                }
                continue;
            }
            if let Some(control) = self.discarding {
                if !self.skip_control(control, at_end) {
                    return;
                }
                continue;
            }
            let bytes = &self.buf[self.start..];
            if let Some(prefix) = self.opening.take() {
                let suffix = &PASTE_START[prefix.matched..];
                if bytes.starts_with(suffix) {
                    let target = prefix.target.shared(self.consume(suffix.len()).1);
                    self.paste = Some(Paste { bytes: (target != InputTarget::Discard).then(Vec::new), target });
                    continue;
                }
                if !at_end && suffix.starts_with(bytes) {
                    self.opening = Some(prefix);
                    return;
                }
            }
            match step(&bytes[..bytes.len().min(MAX_CONTROL_BYTES)]) {
                Step::Done(used, ev) => {
                    let intercepted = bytes[0] == 0x1b && intercept(&bytes[..used]);
                    let (workspace, target) = self.consume(used);
                    if !intercepted {
                        out.extend(ev.map(|input| Received { input, workspace, target }));
                    }
                }
                Step::PasteStart(used) => {
                    let (workspace, target) = self.consume(used);
                    self.paste = Some(Paste { bytes: (workspace == self.workspace).then(Vec::new), target });
                }
                Step::Incomplete if bytes.len() >= MAX_CONTROL_BYTES => {
                    self.discarding = Some(if bytes[1] == b'[' { Control::Csi } else { Control::String });
                    self.consume(2);
                }
                Step::Incomplete if self.expecting && matches!(bytes, [0x1b, b']' | b'P' | b'_' | b'^' | b'X', ..]) => {
                    self.waiting_reply = true;
                    return;
                }
                // Resolving an ambiguous Alt key can expose the start of a
                // character from the same read. Only the key timed out.
                Step::Incomplete if at_end && Self::utf8_prefix(bytes) => return,
                Step::Incomplete if at_end => self.finish_prefix(bytes.len(), out),
                Step::Incomplete => return,
            }
        }
        if at_end {
            self.discarding = None;
        }
    }

    fn read_paste(&mut self, mut paste: Paste, out: &mut Vec<Received>) -> bool {
        let bytes = &self.buf[self.start..];
        let end = bytes.windows(PASTE_END.len()).position(|w| w == PASTE_END);
        let payload = end.unwrap_or_else(|| {
            let suffix = (1..PASTE_END.len()).rev().find(|&n| bytes.ends_with(&PASTE_END[..n])).unwrap_or(0);
            bytes.len() - suffix
        });
        let mut event = None;
        if let Some(text) = &mut paste.bytes {
            if text.len() + payload > MAX_PASTE_BYTES {
                paste.bytes = None;
                event = Some(Input::PasteTooLarge);
            } else {
                text.extend_from_slice(&bytes[..payload]);
                if end.is_some() {
                    let text = String::from_utf8(std::mem::take(text))
                        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                    event = Some(if text.len() <= MAX_PASTE_BYTES {
                        Input::Event(Event::Paste(text))
                    } else {
                        Input::PasteTooLarge
                    });
                }
            }
        }
        let used = payload + end.map_or(0, |_| PASTE_END.len());
        if used > 0 {
            paste.target = paste.target.shared(self.consume(used).1);
        }
        out.extend(event.map(|input| Received { input, workspace: self.workspace, target: paste.target }));
        if end.is_none() {
            self.paste = Some(paste);
        }
        end.is_some()
    }

    fn skip_control(&mut self, control: Control, at_end: bool) -> bool {
        let bytes = &self.buf[self.start..];
        let used = match control {
            Control::Csi => csi_boundary(bytes).map(|(used, _)| used),
            Control::String => string_boundary(bytes).map(|(used, _)| used),
        };
        if let Some(used) = used {
            self.consume(used);
            self.discarding = None;
            true
        } else {
            // A trailing ESC may start the next sequence or finish this
            // string with ST. Wait for that next byte unless input paused.
            let keep = !at_end && matches!(control, Control::String) && bytes.last() == Some(&0x1b);
            self.consume(bytes.len() - usize::from(keep));
            if at_end {
                self.discarding = None;
            }
            false
        }
    }
}

fn key(code: KeyCode, mods: KeyModifiers) -> Input {
    Input::Key(KeyEvent::new(code, mods), KeyInfo::default())
}

fn step(b: &[u8]) -> Step {
    match b[0] {
        0x1b => escape(b),
        _ => match plain_key(b) {
            Some((used, ev)) => Step::Done(used, ev),
            None => Step::Incomplete,
        },
    }
}

/// A key typed without an escape sequence: a control byte or a character.
fn plain_key(b: &[u8]) -> Option<(usize, Option<Input>)> {
    let none = KeyModifiers::NONE;
    let ctrl = KeyModifiers::CONTROL;
    let ev = |code, mods| Some(key(code, mods));
    Some(match b[0] {
        b'\r' => (1, ev(KeyCode::Enter, none)),
        b'\t' => (1, ev(KeyCode::Tab, none)),
        0x7f => (1, ev(KeyCode::Backspace, none)),
        0 => (1, ev(KeyCode::Char(' '), ctrl)),
        c @ 1..=0x1a => (1, ev(KeyCode::Char((b'a' + c - 1) as char), ctrl)),
        c @ 0x1c..=0x1f => (1, ev(KeyCode::Char(b"\\]^_"[(c - 0x1c) as usize] as char), ctrl)),
        c => {
            let len = match c {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                0x80..=0xbf | 0xf8..=0xff => return Some((1, None)),
                _ => 1,
            };
            match std::str::from_utf8(&b[..len.min(b.len())]) {
                Ok(s) => (len, ev(KeyCode::Char(s.chars().next().unwrap()), none)),
                Err(e) => (e.error_len()?, None),
            }
        }
    })
}

fn escape(b: &[u8]) -> Step {
    let Some(&next) = b.get(1) else { return Step::Incomplete };
    match next {
        b'[' => csi(b),
        b'O' => match b.get(2) {
            None => Step::Incomplete,
            Some(0x1b) => Step::Done(2, None),
            Some(&f) => {
                Step::Done(3, letter_key(f).map(|code| functional_key(code, KeyModifiers::NONE, KeyEventKind::Press)))
            }
        },
        // DCS, APC, PM and SOS replies carry nothing the client asks for.
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let body = &b[2..];
            let Some((used, end)) = string_boundary(body) else { return Step::Incomplete };
            let event =
                end.filter(|_| next == b']').map(|i| Input::Osc(String::from_utf8_lossy(&body[..i]).into_owned()));
            Step::Done(2 + used, event)
        }
        0x1b => Step::Done(1, Some(key(KeyCode::Esc, KeyModifiers::NONE))),
        // ESC before a key is alt with it.
        _ => match plain_key(&b[1..]) {
            Some((used, Some(Input::Key(mut k, info)))) => {
                k.modifiers |= KeyModifiers::ALT;
                Step::Done(used + 1, Some(Input::Key(k, info)))
            }
            Some((used, ev)) => Step::Done(used + 1, ev),
            None => Step::Incomplete,
        },
    }
}

/// Returns the bytes to consume and the body length of a terminated string.
/// ESC can also cancel the string and start a new sequence.
fn string_boundary(body: &[u8]) -> Option<(usize, Option<usize>)> {
    let end = body.iter().position(|&c| c == 0x07 || c == 0x1b)?;
    match body[end] {
        0x07 => Some((end + 1, Some(end))),
        _ if *body.get(end + 1)? == b'\\' => Some((end + 2, Some(end))),
        _ => Some((end, None)),
    }
}

fn csi_boundary(body: &[u8]) -> Option<(usize, Option<u8>)> {
    body.iter().enumerate().find_map(|(i, &byte)| match byte {
        0x1b => Some((i, None)),
        0x18 | 0x1a => Some((i + 1, None)),
        0x40..=0x7e => Some((i + 1, Some(byte))),
        _ => None,
    })
}

fn csi(b: &[u8]) -> Step {
    // The Linux console sends F1 to F5 as `ESC [ [ A` to `ESC [ [ E`.
    if b.get(2) == Some(&b'[') {
        return match b.get(3) {
            None => Step::Incomplete,
            Some(0x1b) => Step::Done(3, None),
            Some(&f @ b'A'..=b'E') => Step::Done(4, Some(key(KeyCode::F(f - b'A' + 1), KeyModifiers::NONE))),
            Some(_) => Step::Done(4, None),
        };
    }
    let Some((used, final_byte)) = csi_boundary(&b[2..]) else { return Step::Incomplete };
    let used = used + 2;
    let Some(f) = final_byte else { return Step::Done(used, None) };
    let params = &b[2..used - 1];
    if !params.iter().all(|c| (0x20..=0x3f).contains(c)) {
        return Step::Done(used, None);
    }
    let params = std::str::from_utf8(params).expect("CSI parameters are ASCII");
    // X10 mouse reports carry three raw bytes after the M.
    if f == b'M' && params.is_empty() {
        return if b.len() < used + 3 { Step::Incomplete } else { Step::Done(used + 3, None) };
    }
    if f == b'~' && params == "200" {
        return Step::PasteStart(used);
    }
    Step::Done(used, csi_event(params, f))
}

fn csi_event(params: &str, f: u8) -> Option<Input> {
    // The host queries colors and capabilities, never cursor position.
    // Accept only the legacy Shift/Alt/Ctrl combinations that overlap a
    // row-one position report. A query interceptor gets first refusal.
    if f == b'R' && !matches!(params.as_bytes(), [b'1', b';', b'2'..=b'8']) {
        return None;
    }
    if let Some(p) = params.strip_prefix('<') {
        return mouse(p, f == b'M').map(Input::Event);
    }
    if let Some(p) = params.strip_prefix('?') {
        return match f {
            b'c' => Some(Input::Attributes),
            b'n' if p.starts_with("997;") => Some(Input::SchemeChanged),
            _ => None,
        };
    }
    let mut fields = params.split(';');
    let first = fields.next().unwrap_or_default();
    let (mods, kind) = modifiers(fields.next());
    match f {
        b'u' => kitty_key(first, mods, kind, fields.next()).map(|(key, info)| Input::Key(key, info)),
        b'~' => {
            if first == "27" {
                let (key, mut info) = kitty_key(fields.next()?, mods, kind, None)?;
                info.kitty_code = None;
                return Some(Input::Key(key, info));
            }
            let code = match first.parse::<u16>().ok()? {
                2 => KeyCode::Insert,
                3 => KeyCode::Delete,
                5 => KeyCode::PageUp,
                6 => KeyCode::PageDown,
                1 | 7 => KeyCode::Home,
                4 | 8 => KeyCode::End,
                n @ 11..=15 => KeyCode::F((n - 10) as u8),
                n @ 17..=21 => KeyCode::F((n - 11) as u8),
                n @ 23..=26 => KeyCode::F((n - 12) as u8),
                n @ 28..=29 => KeyCode::F((n - 13) as u8),
                n @ 31..=34 => KeyCode::F((n - 14) as u8),
                _ => return None,
            };
            Some(functional_key(code, mods, kind))
        }
        b'I' => Some(Input::Event(Event::FocusGained)),
        b'O' => Some(Input::Event(Event::FocusLost)),
        b'Z' => Some(key(KeyCode::BackTab, mods | KeyModifiers::SHIFT)),
        _ => {
            let code = letter_key(f)?;
            Some(functional_key(code, mods, kind))
        }
    }
}

fn functional_key(code: KeyCode, mods: KeyModifiers, kind: KeyEventKind) -> Input {
    // Give the CSI/SS3 forms a shared identity outside the CSI-u codepoint range.
    let number = match code {
        KeyCode::Insert => 0,
        KeyCode::Delete => 1,
        KeyCode::Left => 2,
        KeyCode::Right => 3,
        KeyCode::Up => 4,
        KeyCode::Down => 5,
        KeyCode::PageUp => 6,
        KeyCode::PageDown => 7,
        KeyCode::Home => 8,
        KeyCode::End => 9,
        KeyCode::F(n) => 9 + u32::from(n),
        _ => unreachable!(),
    };
    let info = KeyInfo { kitty_code: Some(0x110000 + number), ..KeyInfo::default() };
    Input::Key(KeyEvent::new_with_kind(code, mods, kind), info)
}

/// Keys sent as `CSI` or `SS3` and one letter.
fn letter_key(f: u8) -> Option<KeyCode> {
    Some(match f {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => KeyCode::F(3),
        b'S' => KeyCode::F(4),
        _ => return None,
    })
}

/// A `mods[:event]` field, where mods is one more than a bitmask.
fn modifiers(field: Option<&str>) -> (KeyModifiers, KeyEventKind) {
    let mut parts = field.unwrap_or_default().split(':');
    let bits = parts.next().and_then(|m| m.parse::<u16>().ok()).unwrap_or(1).saturating_sub(1);
    let mut mods = KeyModifiers::NONE;
    for (bit, m) in [
        (1, KeyModifiers::SHIFT),
        (2, KeyModifiers::ALT),
        (4, KeyModifiers::CONTROL),
        (8, KeyModifiers::SUPER),
        (16, KeyModifiers::HYPER),
        (32, KeyModifiers::META),
    ] {
        if bits & bit != 0 {
            mods |= m;
        }
    }
    let kind = match parts.next() {
        Some("2") => KeyEventKind::Repeat,
        Some("3") => KeyEventKind::Release,
        _ => KeyEventKind::Press,
    };
    (mods, kind)
}

/// `CSI code[:shifted[:base]] ; mods[:event] ; text u`, from the kitty
/// keyboard protocol.
fn kitty_key(codes: &str, mods: KeyModifiers, kind: KeyEventKind, text: Option<&str>) -> Option<(KeyEvent, KeyInfo)> {
    let mut codes = codes.split(':');
    let code: u32 = codes.next()?.parse().ok()?;
    let shifted = codes.next().and_then(|c| c.parse().ok()).and_then(char::from_u32);
    let base = codes.next().and_then(|c| c.parse().ok()).and_then(char::from_u32);
    let text: Option<String> =
        text.map(|t| t.split(':').filter_map(|c| c.parse().ok()).filter_map(char::from_u32).collect());
    let (key, mut info) = match code {
        27 => (KeyCode::Esc, KeyInfo::default()),
        13 => (KeyCode::Enter, KeyInfo::default()),
        9 if mods.contains(KeyModifiers::SHIFT) => (KeyCode::BackTab, KeyInfo::default()),
        9 => (KeyCode::Tab, KeyInfo::default()),
        127 | 8 => (KeyCode::Backspace, KeyInfo::default()),
        // Keypad keys that type a character.
        n @ (57399..=57413 | 57415 | 57416) => {
            let c = b"0123456789./*-+?=,"[(n - 57399) as usize] as char;
            (KeyCode::Char(c), KeyInfo { text, ..KeyInfo::default() })
        }
        57414 => (KeyCode::Enter, KeyInfo::default()),
        57417 => (KeyCode::Left, KeyInfo::default()),
        57418 => (KeyCode::Right, KeyInfo::default()),
        57419 => (KeyCode::Up, KeyInfo::default()),
        57420 => (KeyCode::Down, KeyInfo::default()),
        57421 => (KeyCode::PageUp, KeyInfo::default()),
        57422 => (KeyCode::PageDown, KeyInfo::default()),
        57423 => (KeyCode::Home, KeyInfo::default()),
        57424 => (KeyCode::End, KeyInfo::default()),
        57425 => (KeyCode::Insert, KeyInfo::default()),
        57426 => (KeyCode::Delete, KeyInfo::default()),
        n @ 57376..=57398 => (KeyCode::F((n - 57376 + 13) as u8), KeyInfo::default()),
        // Modifier keys alone, media keys and the like.
        57344..=63743 => return None,
        c => {
            let c = char::from_u32(c)?;
            // The character the key typed, as a terminal without the protocol
            // would report it. The text says so best: it covers caps lock and
            // AltGr, which the code doesn't. Without text, shift picks the
            // shifted key.
            let mut chars = text.as_deref().unwrap_or_default().chars();
            let typed = match (chars.next(), chars.next(), mods.contains(KeyModifiers::SHIFT), shifted) {
                (Some(t), None, _, _) => t,
                (_, _, true, Some(s)) => s,
                (_, _, true, None) => c.to_uppercase().next().filter(|_| c.is_lowercase()).unwrap_or(c),
                _ => c,
            };
            (
                KeyCode::Char(typed),
                KeyInfo { physical: Some(base.unwrap_or(c)), unshifted: Some(c), text, ..KeyInfo::default() },
            )
        }
    };
    // Code zero carries composed text without a physical key.
    info.kitty_code = (code != 0).then(|| match code {
        8 => 127,
        _ => info.physical.map_or(code, u32::from),
    });
    Some((KeyEvent::new_with_kind(key, mods, kind), info))
}

/// An SGR mouse report, `CSI < button ; x ; y` and M for a press or m for a
/// release.
fn mouse(params: &str, press: bool) -> Option<Event> {
    let mut f = params.split(';').map(|p| p.parse::<u16>().ok());
    let (b, x, y) = (f.next()??, f.next()??, f.next()??);
    // Buttons 8 to 11, such as back and forward, which nothing here uses.
    if b & 128 != 0 {
        return None;
    }
    let mut modifiers = KeyModifiers::NONE;
    for (bit, m) in [(4, KeyModifiers::SHIFT), (8, KeyModifiers::ALT), (16, KeyModifiers::CONTROL)] {
        if b & bit != 0 {
            modifiers |= m;
        }
    }
    let button = match b & 3 {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        _ => None,
    };
    let kind = if b & 64 != 0 {
        match b & 3 {
            0 => MouseEventKind::ScrollUp,
            1 => MouseEventKind::ScrollDown,
            2 => MouseEventKind::ScrollLeft,
            _ => MouseEventKind::ScrollRight,
        }
    } else if b & 32 != 0 {
        button.map_or(MouseEventKind::Moved, MouseEventKind::Drag)
    } else if press {
        MouseEventKind::Down(button?)
    } else {
        MouseEventKind::Up(button.unwrap_or(MouseButton::Left))
    };
    Some(Event::Mouse(MouseEvent { kind, column: x.saturating_sub(1), row: y.saturating_sub(1), modifiers }))
}

#[cfg(test)]
#[path = "input/delayed_tests.rs"]
mod delayed_tests;

#[cfg(test)]
#[path = "input/handoff_tests.rs"]
mod handoff_tests;

#[cfg(test)]
mod tests;
