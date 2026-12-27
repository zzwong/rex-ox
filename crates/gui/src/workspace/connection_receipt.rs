//! Allowlisted observations of one workspace's connection, attachments, streams and input failures. The recorder
//! accepts no peer data or workspace labels, even to derive an alias.

use std::{
    cell::RefCell,
    fmt::Write as _,
    rc::{Rc, Weak},
    sync::{Arc, Mutex, Weak as SyncWeak},
    time::Duration,
};

use gpui_kit::{prelude::*, *};
use rex_core::{
    input::{InputFailure, InputObserver},
    session::AttachOutcome,
    stream::{Observer, StreamPhase},
};
use rustix::time::{
    ClockId, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, clock_gettime, timerfd_create,
    timerfd_settime,
};
use tokio::io::{Interest, unix::AsyncFd};

use super::{Link, Workspace};
use crate::{
    diagnostics_window::{ReceiptDestination, WorkspaceId},
    sidebar_hosts::{ObserverId, ObserverPhase},
};

const LIMIT: usize = 128;
pub(super) const LIFETIME: Duration = Duration::from_secs(600);
const HEADER: &str = "receipt v1\nW1 H1\n";

#[derive(Clone, Copy)]
pub(super) enum Baseline {
    Connecting,
    Disconnected,
    Reconnecting { loss_observed: bool },
    Connected,
    Observer(ObserverPhase),
}

#[derive(Clone, Copy)]
pub(super) enum Handshake {
    Fresh,
    Resumed,
}

pub(super) enum Transition {
    Lost,
    Back(Handshake),
    SkippedBack,
    Gone,
    Disconnected,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AttemptKey {
    Startup(u64),
    Session { seq: u64, control_id: u64 },
    Recovery { connection: u64, control_id: u64 },
    Host(u64),
}

impl AttemptKey {
    fn kind(self) -> AttemptKind {
        match self {
            Self::Startup(_) => AttemptKind::Startup,
            Self::Session { .. } => AttemptKind::Session,
            Self::Recovery { .. } => AttemptKind::Recovery,
            Self::Host(_) => AttemptKind::Host,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum AttemptKind {
    Startup,
    Session,
    Recovery,
    Host,
}

impl AttemptKind {
    fn label(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Session => "session switch",
            Self::Recovery => "recovery",
            Self::Host => "host preflight",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum AttachmentPhase {
    Start(AttemptKind),
    Rpc(AttachOutcome),
    Failed,
    TargetMissing,
    Superseded,
    LeaseConfirmed,
    LeaseUnconfirmed,
    ViewInstalled,
    ViewUnavailable,
}

impl AttachmentPhase {
    pub(super) fn view(installed: bool) -> Self {
        if installed { Self::ViewInstalled } else { Self::ViewUnavailable }
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Connecting,
    Disconnected,
    Connected(u32),
    Lost(u32),
    Back(u32, Handshake),
    Gone(u32),
    Stream(u32, StreamPhase),
    Route(u32, Route),
    Attachment(u32, AttachmentPhase),
    Input(u32, InputFailure),
    Observer(ObserverPhase),
}

#[derive(Clone, Copy)]
struct Row {
    ticks: u16,
    phase: Phase,
}

const _: () = assert!(LIMIT * std::mem::size_of::<Row>() <= 8 * 1024);
// A five-digit tick, a ten-digit alias, and the longest fixed label fit in 64 bytes.
const _: () = assert!(128 + LIMIT * 64 <= 16 * 1024);

pub(super) struct Recorder {
    started: Duration,
    // Local aliases follow the workspace's accepted connection segments, never
    // the supervisor's potentially newer live socket.
    segment: u32,
    input_connection: Option<u64>,
    input_failures: u8,
    last_stream: u32,
    last_attempt: u32,
    // Only starts observed during this capture can admit a completion.
    attempts: [Option<(AttemptKey, u32)>; 4],
    lost: bool,
    segment_ended: bool,
    omitted: u32,
    first: usize,
    len: usize,
    rows: [Row; LIMIT],
}

impl Recorder {
    pub(super) fn new(now: Duration, baseline: Baseline) -> Self {
        let (segment, lost, phase) = match baseline {
            Baseline::Connecting => (0, false, Phase::Connecting),
            Baseline::Disconnected => (0, false, Phase::Disconnected),
            Baseline::Reconnecting { loss_observed } => (1, loss_observed, Phase::Disconnected),
            Baseline::Connected => (1, false, Phase::Connected(1)),
            Baseline::Observer(phase) => (0, false, Phase::Observer(phase)),
        };
        Self {
            started: now,
            last_stream: 0,
            last_attempt: 0,
            attempts: [None; 4],
            segment,
            input_connection: None,
            input_failures: 0,
            lost,
            segment_ended: false,
            omitted: 0,
            first: 0,
            len: 1,
            rows: [Row { ticks: 0, phase }; LIMIT],
        }
    }

    pub(super) fn expired(&self, now: Duration) -> bool {
        now.saturating_sub(self.started) >= LIFETIME
    }

    fn observe_sidebar(&mut self, now: Duration, phase: ObserverPhase) {
        if let Phase::Observer(previous) = self.rows[(self.first + self.len - 1) % LIMIT].phase
            && previous != phase
        {
            self.append(now, Phase::Observer(phase));
        }
    }

    pub(super) fn observe(&mut self, now: Duration, transition: Transition) {
        let phase = match transition {
            Transition::Back(handshake) => {
                let Some(next) = self.segment.checked_add(1) else {
                    // Never reuse the final alias for a different segment.
                    self.segment_ended = true;
                    return;
                };
                self.segment = next;
                self.lost = false;
                self.segment_ended = false;
                self.input_failures = 0;
                Phase::Back(next, handshake)
            }
            Transition::SkippedBack => {
                // The next loss or close belongs to an untracked socket.
                self.segment_ended = true;
                self.input_connection = None;
                return;
            }
            Transition::Lost if self.segment != 0 && !self.lost && !self.segment_ended => {
                self.lost = true;
                Phase::Lost(self.segment)
            }
            Transition::Gone if self.segment != 0 && !self.segment_ended => {
                self.segment_ended = true;
                Phase::Gone(self.segment)
            }
            Transition::Disconnected => {
                self.segment_ended = true;
                Phase::Disconnected
            }
            _ => return,
        };
        self.append(now, phase);
    }

    fn append(&mut self, now: Duration, phase: Phase) {
        let ticks = (now.saturating_sub(self.started).as_millis() / 100).min(5999) as u16;
        let index = (self.first + self.len) % LIMIT;
        if self.len == LIMIT {
            self.first = (self.first + 1) % LIMIT;
            self.omitted = self.omitted.saturating_add(1);
        } else {
            self.len += 1;
        }
        self.rows[index] = Row { ticks, phase };
    }

    fn start_attempt(&mut self, now: Duration, key: AttemptKey) {
        let Some(alias) = self.last_attempt.checked_add(1) else { return };
        self.last_attempt = alias;
        if let Some((_, old)) = self.attempts[key.kind() as usize].replace((key, alias)) {
            self.append(now, Phase::Attachment(old, AttachmentPhase::Superseded));
        }
        self.append(now, Phase::Attachment(alias, AttachmentPhase::Start(key.kind())));
    }

    fn finish_attempt(
        &mut self,
        now: Duration,
        key: AttemptKey,
        outcome: Option<AttachOutcome>,
        phases: &[AttachmentPhase],
    ) {
        let Some((_, alias)) = self.attempts[key.kind() as usize].take_if(|(current, _)| *current == key) else {
            return;
        };
        for phase in outcome.map(AttachmentPhase::Rpc).into_iter().chain(phases.iter().copied()) {
            self.append(now, Phase::Attachment(alias, phase));
        }
    }

    fn input_failure(&mut self, now: Duration, failure: InputFailure) {
        let bit = 1 << (failure as u8);
        if self.input_failures & bit == 0 {
            self.input_failures |= bit;
            self.append(now, Phase::Input(self.segment, failure));
        }
    }

    pub(super) fn render(&self) -> String {
        let mut text = String::from(HEADER);
        if self.omitted != 0 {
            let _ = writeln!(text, "earlier rows omitted: {}", self.omitted);
        }
        for index in 0..self.len {
            let Row { ticks, phase } = self.rows[(self.first + index) % LIMIT];
            let _ = write!(text, "{ticks} ");
            let _ = match phase {
                Phase::Attachment(alias, phase) => {
                    use AttachmentPhase::*;
                    let _ = write!(text, "A{alias} ");
                    match phase {
                        Start(kind) => writeln!(text, "{} start", kind.label()),
                        Rpc(AttachOutcome::Replied) => writeln!(text, "attach replied"),
                        Rpc(AttachOutcome::Refused) => writeln!(text, "attach explicitly refused"),
                        Rpc(AttachOutcome::Deadline) => writeln!(text, "attach no reply: deadline"),
                        Rpc(AttachOutcome::ConnectionLost) => writeln!(text, "attach no reply: connection lost"),
                        Rpc(AttachOutcome::LocalFailure) | Failed => writeln!(text, "local attempt failed"),
                        TargetMissing => writeln!(text, "target missing"),
                        Superseded => writeln!(text, "superseded locally"),
                        LeaseConfirmed => writeln!(text, "lease confirmed"),
                        LeaseUnconfirmed => writeln!(text, "lease unconfirmed"),
                        ViewInstalled => writeln!(text, "view installed"),
                        ViewUnavailable => writeln!(text, "view unavailable"),
                    }
                }
                Phase::Route(alias, Route::Guest) => writeln!(text, "S{alias} route: pane host (guest)"),
                Phase::Route(alias, Route::Workspace) => writeln!(text, "S{alias} route: workspace server"),
                Phase::Stream(alias, transition) => {
                    let _ = write!(text, "S{alias} ");
                    match transition {
                        StreamPhase::TransportSilent => writeln!(text, "data transport silent"),
                        StreamPhase::LinkDropped => writeln!(text, "link dropped (reason unknown)"),
                        StreamPhase::ResumeAttempted => writeln!(text, "resume attempted"),
                        StreamPhase::Resumed => writeln!(text, "resumed"),
                        StreamPhase::ResumeRefused => writeln!(text, "resume refused"),
                        StreamPhase::ResumeWindowElapsed => writeln!(text, "resume window elapsed"),
                        StreamPhase::SnapshotOpened => writeln!(text, "snapshot stream opened"),
                        StreamPhase::GuestOpened => writeln!(text, "guest snapshot stream opened"),
                        StreamPhase::GuestFallback => writeln!(text, "guest unavailable; trying workspace server"),
                        StreamPhase::SnapshotRefused => writeln!(text, "snapshot stream refused"),
                        StreamPhase::RestartRequested => writeln!(text, "stream restart requested"),
                        StreamPhase::WaitingForControl => writeln!(text, "waiting for control"),
                        StreamPhase::Ended => writeln!(text, "ended"),
                        StreamPhase::RetryScheduled { delay_ms } => writeln!(text, "retry scheduled {delay_ms} ms"),
                    }
                }
                Phase::Connecting => writeln!(text, "connecting"),
                Phase::Disconnected => writeln!(text, "disconnected"),
                Phase::Connected(n) => writeln!(text, "connected C{n}"),
                Phase::Lost(n) => writeln!(text, "control lost C{n}"),
                Phase::Back(n, Handshake::Fresh) => writeln!(text, "back C{n} handshake fresh"),
                Phase::Back(n, Handshake::Resumed) => writeln!(text, "back C{n} handshake resumed"),
                Phase::Gone(n) => writeln!(text, "gone C{n}"),
                Phase::Observer(phase) => {
                    let (label, delay) = match phase {
                        ObserverPhase::NotConnected(delay) => ("not connected", delay),
                        ObserverPhase::Reconnecting(Some(delay)) => ("retry scheduled", Some(delay)),
                        ObserverPhase::Reconnecting(None) => ("retrying", None),
                        ObserverPhase::Offline(delay) => ("offline/backoff", delay),
                        ObserverPhase::Connected => ("connected", None),
                    };
                    let _ = write!(text, "observer {label}");
                    match (phase, delay) {
                        (ObserverPhase::Reconnecting(_), Some(delay)) => writeln!(text, " {} s", delay.seconds()),
                        (_, Some(delay)) => writeln!(text, ", retry scheduled {} s", delay.seconds()),
                        (_, None) => writeln!(text),
                    }
                }
                Phase::Input(n, failure) => {
                    let label = match failure {
                        InputFailure::NotSubmitted => "input not submitted",
                        InputFailure::Refused => "input refused",
                        InputFailure::Deadline => "input outcome unknown (deadline)",
                        InputFailure::ReplyLost => "input outcome unknown (reply lost)",
                        InputFailure::Unclassified => "input failure unclassified",
                        InputFailure::WaitingDiscarded => "waiting input discarded",
                    };
                    writeln!(text, "{label} C{n}")
                }
            };
        }
        text
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptStamp {
    pub(crate) generation: u64,
    pub(crate) armed: bool,
    pub(crate) observer: Option<ObserverId>,
}

// Only the GUI owns the rows. Clearing a capture also erases it for a
// producer that already upgraded its weak reference. A dormant probe can
// retain a weak allocation but never the ring itself.
struct Rows {
    inner: Arc<Mutex<Option<Box<Recorder>>>>,
}

impl Rows {
    fn new(recorder: Recorder) -> Self {
        Self { inner: Arc::new(Mutex::new(Some(Box::new(recorder)))) }
    }
}

impl Drop for Rows {
    fn drop(&mut self) {
        self.inner.lock().unwrap().take();
    }
}

type Recording = RefCell<Option<(Rows, Task<()>)>>;

// Each input path has its own binding even when a replacement control starts
// numbering connections from the same value.
#[derive(Clone, Default)]
pub(super) struct InputBinding(Arc<Mutex<Option<BoundInput>>>);

struct BoundInput {
    generation: u64,
    rows: SyncWeak<Mutex<Option<Box<Recorder>>>>,
}

impl InputBinding {
    fn bind(&self, generation: u64, rows: &Rows) {
        *self.0.lock().unwrap() = Some(BoundInput { generation, rows: Arc::downgrade(&rows.inner) });
    }

    fn with_recorder(&self, connection: u64, capture: u64, f: impl FnOnce(&mut Recorder, Duration)) {
        let Ok(binding) = self.0.try_lock() else { return };
        let Some(binding) = binding.as_ref().filter(|binding| binding.generation == capture) else { return };
        let Some(rows) = binding.rows.upgrade() else { return };
        let Ok(mut rows) = rows.try_lock() else { return };
        let Some(recorder) = rows.as_mut().filter(|recorder| recorder.input_connection == Some(connection)) else {
            return;
        };
        let now = boot_time();
        if recorder.expired(now) {
            rows.take();
        } else {
            f(recorder, now);
        }
    }

    pub(super) fn note_failure(&self, connection: u64, failure: InputFailure) {
        if let Some(capture) = self.capture(connection) {
            self.failure(connection, capture, failure);
        }
    }
}

impl InputObserver for InputBinding {
    fn capture(&self, connection: u64) -> Option<u64> {
        let binding = self.0.try_lock().ok()?;
        let binding = binding.as_ref()?;
        let rows = binding.rows.upgrade()?;
        let rows = rows.try_lock().ok()?;
        (rows.as_ref()?.input_connection == Some(connection)).then_some(binding.generation)
    }

    fn failure(&self, connection: u64, capture: u64, failure: InputFailure) {
        self.with_recorder(connection, capture, |recorder, now| recorder.input_failure(now, failure));
    }

    fn recovered(&self, connection: u64, capture: u64) {
        self.with_recorder(connection, capture, |recorder, _| recorder.input_failures = 0);
    }
}

// A binding belongs to one installed follower in one workspace's inbox.
// The supervisor holds only a weak probe. Repairing a pane retires its binding
// even if the same block immediately reopens in the same inbox.
#[derive(Default)]
pub(super) struct StreamBinding(Arc<Mutex<BoundCapture>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Workspace,
    Guest,
}

#[derive(Default)]
struct BoundCapture {
    remote: bool,
    route: Option<Route>,
    rows: SyncWeak<Mutex<Option<Box<Recorder>>>>,
    alias: Option<u32>,
}

impl StreamBinding {
    pub(super) fn for_pane(remote: bool) -> Self {
        Self(Arc::new(Mutex::new(BoundCapture { remote, ..Default::default() })))
    }

    pub(super) fn observer(&self) -> Observer {
        let probe = Arc::downgrade(&self.0);
        Box::new(move |phase| {
            let Some(slot) = probe.upgrade() else { return };
            let mut binding = slot.lock().unwrap();
            if binding.remote {
                binding.route = match phase {
                    StreamPhase::GuestOpened => Some(Route::Guest),
                    StreamPhase::SnapshotOpened | StreamPhase::Resumed => Some(Route::Workspace),
                    _ => None,
                };
            }
            binding.record(Some(phase));
        })
    }

    fn bind(&self, rows: &Rows) {
        let mut binding = self.0.lock().unwrap();
        binding.rows = Arc::downgrade(&rows.inner);
        binding.alias = None;
        if binding.route.is_some() {
            binding.record(None);
        }
    }
}

impl BoundCapture {
    fn record(&mut self, phase: Option<StreamPhase>) {
        let Some(rows) = self.rows.upgrade() else { return };
        let mut guard = rows.lock().unwrap();
        let Some(recorder) = guard.as_mut() else { return };
        let now = boot_time();
        if recorder.expired(now) {
            guard.take();
            return;
        }
        let alias = match self.alias {
            Some(alias) => alias,
            None => {
                let Some(alias) = recorder.last_stream.checked_add(1) else { return };
                recorder.last_stream = alias;
                self.alias = Some(alias);
                alias
            }
        };
        if let Some(phase) = phase {
            recorder.append(now, Phase::Stream(alias, phase));
        }
        if let Some(route) = self.route {
            recorder.append(now, Phase::Route(alias, route));
        }
    }
}

impl Drop for StreamBinding {
    fn drop(&mut self) {
        // A callback may already have upgraded the probe. Serialize retirement
        // with admission so that even this callback cannot outlive the installation.
        *self.0.lock().unwrap() = BoundCapture::default();
    }
}

#[derive(Default)]
pub(super) struct WorkspaceReceipt {
    generation: u64,
    recording: Option<Rc<Recording>>,
    observer: Option<ObserverId>,
    pub(super) input: InputBinding,
}

impl WorkspaceReceipt {
    pub(super) fn observer(&self) -> Option<ObserverId> {
        self.observer
    }

    pub(super) fn start_attempt(&self, key: AttemptKey) {
        self.record_attempt(|recorder, now| recorder.start_attempt(now, key));
    }

    pub(super) fn finish_attempt(&self, key: AttemptKey, outcome: Option<AttachOutcome>, phases: &[AttachmentPhase]) {
        self.record_attempt(|recorder, now| recorder.finish_attempt(now, key, outcome, phases));
    }

    pub(super) fn fail_attempt(&self, key: AttemptKey, outcome: Option<AttachOutcome>, missing: bool) {
        let phases: &[_] = match outcome {
            None if missing => &[AttachmentPhase::TargetMissing],
            None | Some(AttachOutcome::Replied) => &[AttachmentPhase::Failed],
            Some(_) => &[],
        };
        self.finish_attempt(key, outcome, phases);
    }

    pub(super) fn supersede(&self, kind: AttemptKind) {
        self.record_attempt(|recorder, now| {
            if let Some((_, alias)) = recorder.attempts[kind as usize].take() {
                recorder.append(now, Phase::Attachment(alias, AttachmentPhase::Superseded));
            }
        });
    }

    fn record_attempt(&self, record: impl FnOnce(&mut Recorder, Duration)) {
        if self.observer.is_some() {
            return;
        }
        let Some(capture) = &self.recording else { return };
        let capture = capture.borrow();
        let Some((rows, _)) = capture.as_ref() else { return };
        let mut rows = rows.inner.lock().unwrap();
        let Some(recorder) = rows.as_mut() else { return };
        let now = boot_time();
        if recorder.expired(now) {
            // Leave the timer registered so Diagnostics hears about expiry.
            rows.take();
        } else {
            record(recorder, now);
        }
    }

    pub(super) fn replace_input_observer(&mut self) -> InputBinding {
        let old = std::mem::take(&mut self.input);
        old.0.lock().unwrap().take();
        if self.observer.is_none()
            && let Some(recording) = &self.recording
            && let Some((rows, _)) = recording.borrow().as_ref()
        {
            self.input.bind(self.generation, rows);
        }
        self.input.clone()
    }

    pub(super) fn bind_stream(&self, binding: &StreamBinding) {
        if self.observer.is_none()
            && let Some(recording) = &self.recording
            && let Some((rows, _)) = recording.borrow().as_ref()
        {
            binding.bind(rows);
        }
    }

    pub(super) fn clear(&mut self) {
        self.observer = None;
        if let Some(recording) = self.recording.take() {
            recording.borrow_mut().take();
        }
    }

    pub(super) fn observe_sidebar(&self, id: ObserverId, phase: ObserverPhase, cx: &mut App) {
        if self.observer == Some(id) {
            self.record_status(cx, |recorder, now| recorder.observe_sidebar(now, phase));
        }
    }

    fn with_live<T>(&self, f: impl FnOnce(&mut Recorder, Duration) -> T) -> Option<T> {
        self.with_live_at(boot_time, f)
    }

    fn with_live_at<T>(
        &self,
        now: impl FnOnce() -> Duration,
        f: impl FnOnce(&mut Recorder, Duration) -> T,
    ) -> Option<T> {
        let mut recording = self.recording.as_ref()?.borrow_mut();
        let mut rows = recording.as_ref()?.0.inner.lock().unwrap();
        let now = now();
        if rows.as_ref().is_none_or(|r| r.expired(now)) {
            drop(rows);
            recording.take();
            return None;
        }
        Some(f(rows.as_mut()?, now))
    }

    pub(super) fn observe(&self, transition: Transition, cx: &mut App) {
        self.record_control(cx, |recorder, now| recorder.observe(now, transition));
    }

    pub(super) fn observe_back(&self, connection: u64, handshake: Handshake, cx: &mut App) {
        self.record_control(cx, |recorder, now| {
            recorder.observe(now, Transition::Back(handshake));
            recorder.input_connection = (!recorder.segment_ended).then_some(connection);
        });
    }

    fn record_control(&self, cx: &mut App, f: impl FnOnce(&mut Recorder, Duration)) {
        if self.observer.is_none() {
            self.record_status(cx, f);
        }
    }

    fn record_status(&self, cx: &mut App, f: impl FnOnce(&mut Recorder, Duration)) {
        if self.recording.as_ref().is_some_and(|active| active.borrow().is_some()) && self.with_live(f).is_none() {
            // An event may erase the rows just before the expiry task runs.
            cx.defer(crate::diagnostics_window::receipt_changed);
        }
    }
}

// The app arbitrates consent but owns neither the rows nor the expiry task.
struct ReceiptOwner {
    destination: ReceiptDestination,
    recording: Weak<Recording>,
}

impl Global for ReceiptOwner {}

pub(crate) fn revoke_other_receipt(keep: Option<ReceiptDestination>, cx: &mut App) {
    if cx.try_global::<ReceiptOwner>().is_some_and(|owner| Some(owner.destination) != keep) {
        let owner = cx.remove_global::<ReceiptOwner>();
        if let Some(recording) = owner.recording.upgrade() {
            recording.borrow_mut().take();
        }
    }
}

fn erase_recording(weak: &Weak<Recording>) -> bool {
    weak.upgrade().is_some_and(|recording| recording.borrow_mut().take().is_some())
}

fn boot_time() -> Duration {
    let now = clock_gettime(ClockId::Boottime);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

fn receipt_timer(deadline: Duration, rt: &tokio::runtime::Handle) -> std::io::Result<AsyncFd<rustix::fd::OwnedFd>> {
    // GPUI and Tokio timers don't count time spent suspended on Linux.
    // CLOCK_BOOTTIME does, so this one-shot wakes on resume if the deadline passed.
    let fd = timerfd_create(TimerfdClockId::Boottime, TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK)?;
    timerfd_settime(
        &fd,
        TimerfdTimerFlags::ABSTIME,
        &Itimerspec {
            it_interval: Timespec::default(),
            it_value: Timespec { tv_sec: deadline.as_secs() as _, tv_nsec: deadline.subsec_nanos().into() },
        },
    )?;
    let _entered = rt.enter();
    // SAFETY: AsyncFd owns the timer descriptor, which stays open and refers
    // to the same timer until the registration is dropped.
    unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.map_err(Into::into)
}

impl Workspace {
    pub(super) fn revoke_hidden_observer_receipt(&mut self) -> bool {
        if self.receipt_observer_available() {
            return false;
        }
        self.connection_receipt.clear();
        true
    }

    fn receipt_observer_available(&self) -> bool {
        self.connection_receipt.observer().is_none_or(|id| self.receipt_observers().any(|(other, _, _)| id == other))
    }

    pub(crate) fn receipt_destination(&self, window: WindowId, entity: EntityId) -> ReceiptDestination {
        ReceiptDestination {
            workspace: WorkspaceId { window: window.as_u64(), entity: entity.as_u64() },
            epoch: self.diagnostics_destination_epoch,
        }
    }

    pub(crate) fn receipt_stamp(&self) -> ReceiptStamp {
        let armed = self.receipt_observer_available() && self.connection_receipt.with_live(|_, _| ()).is_some();
        ReceiptStamp {
            generation: self.connection_receipt.generation,
            armed,
            observer: self.connection_receipt.observer.filter(|_| armed),
        }
    }

    pub(crate) fn start_receipt(
        &mut self,
        destination: ReceiptDestination,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let baseline = if self.current_control(self.accepted_epoch()) {
            Baseline::Connected
        } else {
            match self.status() {
                Link::Connecting => Baseline::Connecting,
                Link::Up | Link::Restored(_) => Baseline::Reconnecting { loss_observed: false },
                Link::Lost(_) => Baseline::Reconnecting { loss_observed: true },
                _ => Baseline::Disconnected,
            }
        };
        self.arm_receipt(destination, baseline, None, cx)
    }

    pub(crate) fn start_observer_receipt(
        &mut self,
        destination: ReceiptDestination,
        id: ObserverId,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let (_, _, phase) = self
            .receipt_observers()
            .find(|(other, _, _)| *other == id)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        self.arm_receipt(destination, Baseline::Observer(phase), Some(id), cx)
    }

    fn arm_receipt(
        &mut self,
        destination: ReceiptDestination,
        baseline: Baseline,
        observer: Option<ObserverId>,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let now = boot_time();
        let fd = receipt_timer(now + LIFETIME, &self.rt)?;
        self.connection_receipt.clear();
        revoke_other_receipt(None, cx);
        let recording = Rc::new(Recording::default());
        let weak = Rc::downgrade(&recording);
        let expiry = cx.spawn(async move |_, cx| {
            let _ = fd.readable().await;
            if erase_recording(&weak) {
                cx.update(crate::diagnostics_window::receipt_changed);
            }
        });
        let mut recorder = Recorder::new(now, baseline);
        if recorder.segment != 0 && self.installed_control().is_some() {
            recorder.input_connection = Some(self.accepted_epoch());
        }
        let rows = Rows::new(recorder);
        self.connection_receipt.generation += 1;
        self.connection_receipt.observer = observer;
        if observer.is_none() {
            self.terminals.bind_current_receipts(|receipt| receipt.bind(&rows));
            self.connection_receipt.input.bind(self.connection_receipt.generation, &rows);
        }
        recording.replace(Some((rows, expiry)));
        cx.set_global(ReceiptOwner { destination, recording: Rc::downgrade(&recording) });
        self.connection_receipt.recording = Some(recording);
        Ok(())
    }

    pub(crate) fn copy_receipt(&self) -> Option<String> {
        if !self.receipt_observer_available() {
            return None;
        }
        self.connection_receipt.with_live(|recorder, _| recorder.render())
    }

    pub(crate) fn clear_receipt(&mut self) {
        self.connection_receipt.clear();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod receipt_tests;
