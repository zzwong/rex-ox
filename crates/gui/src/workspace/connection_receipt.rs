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

#[derive(Default)]
struct BoundCapture {
    rows: SyncWeak<Mutex<Option<Box<Recorder>>>>,
    alias: Option<u32>,
}

impl StreamBinding {
    pub(super) fn observer(&self) -> Observer {
        let probe = Arc::downgrade(&self.0);
        Box::new(move |phase| {
            let Some(slot) = probe.upgrade() else { return };
            let mut binding = slot.lock().unwrap();
            let Some(rows) = binding.rows.upgrade() else { return };
            let mut guard = rows.lock().unwrap();
            let Some(recorder) = guard.as_mut() else { return };
            let now = boot_time();
            if recorder.expired(now) {
                guard.take();
                return;
            }
            let alias = match binding.alias {
                Some(alias) => alias,
                None => {
                    let Some(alias) = recorder.last_stream.checked_add(1) else { return };
                    recorder.last_stream = alias;
                    binding.alias = Some(alias);
                    alias
                }
            };
            recorder.append(now, Phase::Stream(alias, phase));
        })
    }

    fn bind(&self, rows: &Rows) {
        *self.0.lock().unwrap() = BoundCapture { rows: Arc::downgrade(&rows.inner), alias: None };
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
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn input_rows_coalesce_and_respect_capture_and_connection() {
        let start = boot_time();
        let make_rows = || {
            let mut recorder = Recorder::new(start, Baseline::Connected);
            recorder.input_connection = Some(42);
            Rows::new(recorder)
        };
        let binding = InputBinding::default();
        assert_eq!(binding.capture(42), None);
        let old = make_rows();
        binding.bind(1, &old);
        let token = binding.capture(42).unwrap();
        drop(old);
        assert_eq!(binding.capture(42), None);
        let rows = make_rows();
        binding.bind(2, &rows);
        binding.failure(42, token, InputFailure::Unclassified);
        let token = binding.capture(42).unwrap();
        assert_eq!(binding.capture(43), None);
        for _ in 0..256 {
            binding.failure(42, token, InputFailure::Refused);
            binding.failure(42, token, InputFailure::WaitingDiscarded);
        }
        binding.recovered(42, token);
        binding.failure(42, token, InputFailure::Refused);
        {
            let mut guard = rows.inner.lock().unwrap();
            // A busy receipt cannot delay a reply or emit an observation on the wrong connection.
            binding.failure(42, token, InputFailure::Unclassified);
            let recorder = guard.as_mut().unwrap();
            recorder.observe(start, Transition::Back(Handshake::Resumed));
            recorder.input_connection = Some(43);
        }
        binding.failure(42, token, InputFailure::ReplyLost);
        binding.failure(43, token, InputFailure::Deadline);
        let guard = rows.inner.lock().unwrap();
        let text = guard.as_ref().unwrap().render();
        assert_eq!(
            text.lines().skip(2).map(|line| line.split_once(' ').unwrap().1).collect::<Vec<_>>(),
            [
                "connected C1",
                "input refused C1",
                "waiting input discarded C1",
                "input refused C1",
                "back C2 handshake resumed",
                "input outcome unknown (deadline) C2",
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_v1_allowlist_and_client_observation_order() {
        let start = Duration::from_secs(100);
        let mut recorder = Recorder::new(start, Baseline::Connected);
        for (ms, transition) in [
            (99, Transition::Lost),
            (100, Transition::Lost), // A second loss before an accepted Back has no new segment.
            (299, Transition::Back(Handshake::Resumed)),
            (300, Transition::Lost),
            (310, Transition::Back(Handshake::Fresh)),
            (320, Transition::Gone),
        ] {
            recorder.observe(start + Duration::from_millis(ms), transition);
        }
        assert_eq!(
            recorder.render(),
            concat!(
                "receipt v1\nW1 H1\n0 connected C1\n0 control lost C1\n",
                "2 back C2 handshake resumed\n3 control lost C2\n3 back C3 handshake fresh\n3 gone C3\n",
            ),
        );
    }

    #[::core::prelude::v1::test]
    fn offline_baseline_does_not_backfill_prior_incidents() {
        let mut recorder = Recorder::new(Duration::ZERO, Baseline::Disconnected);
        assert_eq!(recorder.render(), "receipt v1\nW1 H1\n0 disconnected\n");
        recorder.observe(Duration::from_secs(1), Transition::Disconnected);
        recorder.observe(Duration::from_secs(2), Transition::Back(Handshake::Fresh));
        assert_eq!(
            recorder.render(),
            "receipt v1\nW1 H1\n0 disconnected\n10 disconnected\n20 back C1 handshake fresh\n",
        );
        let mut recorder = Recorder::new(Duration::ZERO, Baseline::Reconnecting { loss_observed: true });
        recorder.observe(Duration::from_secs(1), Transition::Gone);
        assert_eq!(recorder.render(), "receipt v1\nW1 H1\n0 disconnected\n10 gone C1\n");
        assert_eq!(Recorder::new(Duration::ZERO, Baseline::Connecting).render(), "receipt v1\nW1 H1\n0 connecting\n",);
    }

    #[::core::prelude::v1::test]
    fn stream_aliases_follow_the_installation_and_capture_across_control_recovery() {
        // Two installations of the same pane can overlap while the retired worker winds down.
        let old = StreamBinding::default();
        let old_peer = old.observer();
        old_peer(StreamPhase::SnapshotOpened);
        let rows = Rows::new(Recorder::new(boot_time(), Baseline::Connected));
        old.bind(&rows);
        old_peer(StreamPhase::TransportSilent);
        rows.inner.lock().unwrap().as_mut().unwrap().observe(boot_time(), Transition::Back(Handshake::Resumed));
        old_peer(StreamPhase::Resumed);
        let replacement = StreamBinding::default();
        replacement.bind(&rows);
        let live_peer = replacement.observer();
        drop(old);
        old_peer(StreamPhase::Ended);
        live_peer(StreamPhase::SnapshotOpened);
        let phases = |rows: &Rows| {
            rows.inner
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .render()
                .lines()
                .skip(2)
                .map(|line| line.split_once(' ').unwrap().1.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            phases(&rows),
            [
                "connected C1",
                "S1 data transport silent",
                "back C2 handshake resumed",
                "S1 resumed",
                "S2 snapshot stream opened"
            ]
        );

        let in_flight = rows.inner.clone();
        drop(rows);
        assert!(in_flight.lock().unwrap().is_none());
        live_peer(StreamPhase::ResumeRefused);
        let fresh = Rows::new(Recorder::new(boot_time(), Baseline::Connected));
        replacement.bind(&fresh);
        old_peer(StreamPhase::Ended);
        live_peer(StreamPhase::WaitingForControl);
        assert_eq!(phases(&fresh), ["connected C1", "S1 waiting for control"]);
    }

    #[::core::prelude::v1::test]
    fn ring_evicts_whole_rows_and_caps_decimal_widths() {
        let mut recorder = Recorder::new(Duration::ZERO, Baseline::Connected);
        recorder.segment = u32::MAX - (LIMIT as u32 + 1);
        let now = LIFETIME - Duration::from_millis(1);
        for _ in 1..LIMIT {
            recorder.observe(now, Transition::Back(Handshake::Resumed));
        }
        assert_eq!(recorder.len, LIMIT);
        assert_eq!(recorder.omitted, 0);
        assert!(recorder.render().lines().nth(2).unwrap().ends_with("connected C1"));
        for _ in 0..2 {
            recorder.observe(now, Transition::Back(Handshake::Resumed));
        }
        assert_eq!(recorder.omitted, 2);
        assert_eq!(recorder.len, LIMIT);
        assert_eq!(recorder.render().lines().nth(3).unwrap(), "5999 back C4294967168 handshake resumed");
        assert_eq!(recorder.render().lines().last().unwrap(), "5999 back C4294967295 handshake resumed");

        recorder.omitted = u32::MAX;
        let max = recorder.render();
        assert_eq!(max.lines().nth(2), Some("earlier rows omitted: 4294967295"));
        assert_eq!(max.lines().count(), LIMIT + 3);
        assert!(max.is_ascii() && max.len() <= 16 * 1024);
        recorder.observe(now, Transition::Back(Handshake::Fresh));
        recorder.observe(now, Transition::Lost);
        assert_eq!(recorder.render(), max);

        let mut recorder = Recorder::new(Duration::ZERO, Baseline::Connected);
        recorder.len = LIMIT;
        recorder.omitted = u32::MAX;
        recorder.observe(now, Transition::Lost);
        assert_eq!(recorder.omitted, u32::MAX);
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use crate::workspace::{
        Command, Msg, Opening, SwitchIntent,
        switching::PendingHostSwitch,
        tests::{
            accept_test_peer, connect_test_peer, install_test_terminal_control, install_test_terminal_peer,
            test_workspace_root_at, with_test_clipboard_workspace, with_test_workspace_then, with_test_workspace_using,
        },
    };
    use gpui_kit::{AppContext, WindowOptions};
    use rex_core::{control::Event, session};
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn resume_event_and_deliberate_lookup_do_not_enter_copy_receipt_or_saved_state() {
        use futures::{SinkExt, StreamExt};
        use serde_json::Value;
        use tokio_tungstenite::tungstenite::Message;

        crate::workspace::tests::with_test_clipboard_workspace_configured(
            module_path!(),
            "resume_event_and_deliberate_lookup_do_not_enter_copy_receipt_or_saved_state",
            |child, _| {
                child.env("REX_OX_API_REVISION", "30");
            },
            |handle, app| {
                let fixture = rex_core::program_resume::stable_r31_fixture();
                let session_event = &fixture["live_event"]["payload"]["payload"];
                let session_id = session_event["session_id"].as_str().unwrap();
                let block_id = session_event["event"]["payload"]["block_id"].as_str().unwrap();
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, mut events, mut peer) = rt.block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (control, peer) = tokio::join!(
                        rex_core::control::Control::connect_as(&endpoint, "fixture"),
                        accept_test_peer(&listener, false),
                    );
                    let (ctl, events) = control.unwrap();
                    (ctl, events, peer)
                });
                assert_eq!(ctl.connection_info().unwrap().revision, 30);
                app.update(|cx| {
                    handle
                        .update(cx, |ws, _, cx| {
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                        })
                        .unwrap();
                });
                let scratch = tempfile::tempdir().unwrap();
                let mut capture = |directory: &std::path::Path| {
                    app.update(|cx| {
                        handle
                            .update(cx, |ws, window, cx| {
                                let expected = ws.report(window);
                                ws.command_in(Command::CopyVersionInfo, window, cx);
                                let version = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                                assert_eq!(version, expected.version_info());
                                ws.command_in(Command::CopyDebugInfo, window, cx);
                                let debug = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                                assert_eq!(debug, expected.debug_info());
                                let receipt = ws.copy_receipt().unwrap();
                                assert_eq!(phases(ws), ["connected C1"]);

                                let settings_path = directory.join("settings.json");
                                ws.settings.save_to_path(&settings_path).unwrap();
                                let settings = std::fs::read_to_string(settings_path).unwrap();
                                let last = crate::last_session::LastSession {
                                    server: ws.endpoint().to_owned(),
                                    session_id: ws.shown_id().to_owned(),
                                };
                                let state_path = directory.join("last-session.json");
                                crate::last_session::store_at(&state_path, &last).unwrap();
                                let state = std::fs::read_to_string(state_path).unwrap();
                                assert_eq!(
                                    serde_json::from_str::<Value>(&state).unwrap(),
                                    json!({"server": last.server, "session_id": last.session_id}),
                                );
                                (version, debug, receipt, settings, state, ws.settings.to_json())
                            })
                            .unwrap()
                    })
                };
                let before = capture(&scratch.path().join("before"));
                rt.block_on(async {
                    assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
                });

                let mut event = fixture["live_event"].clone();
                // A live event must stay private even if a peer adds reply-only fields.
                let live = &mut event["payload"]["payload"]["event"]["payload"]["payload"];
                live["records"][0]["env"] = fixture["direct_reply"]["records"][0]["env"].clone();
                live["records"][0]["future"] = json!("LAB_UNKNOWN_FUTURE_CANARY");
                let lookup = ctl.request_program_resume(ctl.connection(), session_id, block_id).unwrap();
                let (details, ()) = rt.block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        tokio::join!(lookup, async {
                            peer.send(Message::text(event.to_string())).await.unwrap();
                            let request = peer.next().await.unwrap().unwrap().into_text().unwrap();
                            let request: Value = serde_json::from_str(&request).unwrap();
                            assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
                            assert_eq!(
                                request["payload"],
                                json!({
                                    "session_id": session_id, "block_id": block_id, "args": {},
                                })
                            );
                            peer.send(Message::text(
                                json!({
                                    "type": "response", "seq": 2, "id": request["id"],
                                    "payload": fixture["direct_reply"],
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        })
                    })
                    .await
                    .unwrap()
                });
                let details = details.expect("the deliberate typed lookup must succeed");
                assert_eq!(details.records.len(), 1);
                assert_eq!(details.arguments[0].lines, ["-I", "fixture.py", "--restored"]);
                assert!(matches!(
                    ctl.program_resume().state(session_id, block_id),
                    rex_core::program_resume::State::Present { .. }
                ));
                assert!(matches!(events.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
                let after = capture(&scratch.path().join("after"));
                assert_eq!(
                    after, before,
                    "only explicit connection and local environment fields may be copied or saved"
                );
                for text in [&after.0, &after.1, &after.2, &after.3, &after.4, &after.5.to_string()] {
                    for private in [
                        "LAB_FAKE_TOKEN",
                        "sk-test-SYNTHETIC-0000",
                        "LAB_ALPHA",
                        "lab=only",
                        "LAB_UNKNOWN_FUTURE_CANARY",
                        "resume-demo",
                        "fixture.py",
                        "--restored",
                    ] {
                        assert!(!text.contains(private), "{text}");
                    }
                }
                rt.block_on(async {
                    assert!(
                        tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err(),
                        "copying reports, the receipt and client state must not query Program Resume"
                    );
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_expiry_timer_wakes_without_traffic() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let fd = receipt_timer(boot_time(), rt.handle()).unwrap();
        rt.block_on(async {
            let _ready = tokio::time::timeout(Duration::from_secs(2), fd.readable()).await.unwrap().unwrap();
        });
    }

    #[::core::prelude::v1::test]
    fn receipt_erases_on_wake_or_access_and_old_wakes_cannot_clear_a_new_capture() {
        with_test_workspace_using(
            module_path!(),
            "receipt_erases_on_wake_or_access_and_old_wakes_cannot_clear_a_new_capture",
            true,
            |_, cx| {
                let mut receipt = WorkspaceReceipt::default();
                let export =
                    |receipt: &WorkspaceReceipt, now| receipt.with_live_at(|| now, |recorder, _| recorder.render());
                assert!(receipt.with_live_at(|| panic!("off should not read the clock"), |_, _| ()).is_none());
                let start = Duration::from_secs(7);
                let arm = || {
                    Rc::new(RefCell::new(Some((
                        Rows::new(Recorder::new(start, Baseline::Connected)),
                        cx.background_executor().spawn(std::future::pending()),
                    ))))
                };
                receipt.recording = Some(arm());
                assert!(export(&receipt, start + LIFETIME - Duration::from_millis(1)).is_some());
                assert!(export(&receipt, start + LIFETIME + Duration::from_secs(1800)).is_none());
                assert!(receipt.recording.as_ref().unwrap().borrow().is_none());

                receipt.recording = Some(arm());
                let old = Rc::downgrade(receipt.recording.as_ref().unwrap());
                receipt.clear();
                receipt.recording = Some(arm());
                assert!(!erase_recording(&old));
                assert!(export(&receipt, start).is_some());
                let wake = Rc::downgrade(receipt.recording.as_ref().unwrap());
                assert!(erase_recording(&wake));
                assert!(receipt.recording.as_ref().unwrap().borrow().is_none());
                assert!(export(&receipt, start + LIFETIME).is_none());
            },
        );
    }

    #[::core::prelude::v1::test]
    fn close_reasons_and_endpoints_do_not_change_the_control_rows() {
        with_test_workspace_using(
            module_path!(),
            "close_reasons_and_endpoints_do_not_change_the_control_rows",
            true,
            |_, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
                let mut phase_lists = Vec::new();
                for (endpoint, reason) in [
                    ("ssh://fixture:canary@disallowed.invalid:2222/fixture/a", "token=CANARY-a\n400 gone C555"),
                    ("unix:///fixture/b.sock", "ACTUAL PEER REASON B\n5 back C678 handshake resumed"),
                ] {
                    let handle = cx
                        .open_window_sync(WindowOptions::default(), |window, cx| {
                            cx.new(|cx| {
                                let mut ws = test_workspace_root_at(rt.handle(), endpoint, window, cx);
                                // Keep the shown root's status while omitting its transport.
                                crate::workspace::tests::mark_test_attached(&mut ws);
                                ws
                            })
                        })
                        .unwrap();
                    let phases = handle
                        .update(cx, |ws, window, cx| {
                            let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                            ws.start_receipt(destination, cx).unwrap();
                            ws.on_event(Event::Lost(reason.into()), window, cx);
                            ws.on_event(Event::Gone(reason.into()), window, cx);
                            ws.copy_receipt()
                                .unwrap()
                                .lines()
                                .map(|line| match line.split_once(' ') {
                                    Some((ticks, phase)) if ticks.parse::<u16>().is_ok() => phase.to_owned(),
                                    _ => line.to_owned(),
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap();
                    phase_lists.push(phases);
                }
                assert_eq!(phase_lists[0], ["receipt v1", "W1 H1", "disconnected", "control lost C1", "gone C1"]);
                assert_eq!(phase_lists[0], phase_lists[1]);
            },
        );
    }

    fn phases(ws: &Workspace) -> Vec<String> {
        ws.copy_receipt().unwrap().lines().skip(2).map(|line| line.split_once(' ').unwrap().1.to_owned()).collect()
    }

    #[::core::prelude::v1::test]
    fn receipt_uses_only_the_winning_preflight_sequence_and_fixed_outcomes() {
        with_test_clipboard_workspace(
            module_path!(),
            "receipt_uses_only_the_winning_preflight_sequence_and_fixed_outcomes",
            |handle, app| {
                app.update(|cx| {
                    handle
                        .update(cx, |ws, _, cx| {
                            let _peer = install_test_terminal_peer(ws);
                            ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                            let label = "same display label";
                            let start = |ws: &mut Workspace| {
                                ws.start_pre_flight_switch(
                                    "http://127.0.0.1:1".into(),
                                    label.into(),
                                    session::HostTarget::ExactSession {
                                        id: "session:canary".into(),
                                        label: label.into(),
                                    },
                                    SwitchIntent::Chosen,
                                )
                            };
                            let failed = |seq, error, attach_outcome| Msg::HostSwitchFailed {
                                seq,
                                canonical: "unix:///private-canary.sock".into(),
                                host_name: label.into(),
                                error,
                                attach_outcome,
                            };
                            let stale = start(ws);
                            ws.choose_switch_target();
                            let current = start(ws);
                            ws.on_msg(
                                failed(stale, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Refused)),
                                cx,
                            );
                            ws.on_msg(
                                failed(
                                    current,
                                    session::HostSwitchError::AttachFailed,
                                    Some(AttachOutcome::ConnectionLost),
                                ),
                                cx,
                            );
                            let current = start(ws);
                            let missing =
                                session::HostSwitchError::SessionGone { label: label.into(), refreshed_sessions: None };
                            ws.on_msg(failed(current, missing, None), cx);
                            let current = start(ws);
                            ws.on_msg(
                                failed(current, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Refused)),
                                cx,
                            );
                            let current = start(ws);
                            ws.on_msg(
                                failed(current, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Replied)),
                                cx,
                            );
                            assert_eq!(
                                phases(ws),
                                [
                                    "connected C1",
                                    "A1 host preflight start",
                                    "A1 superseded locally",
                                    "A2 host preflight start",
                                    "A2 attach no reply: connection lost",
                                    "A3 host preflight start",
                                    "A3 target missing",
                                    "A4 host preflight start",
                                    "A4 attach explicitly refused",
                                    "A5 host preflight start",
                                    "A5 attach replied",
                                    "A5 local attempt failed",
                                ]
                            );
                        })
                        .unwrap();
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_does_not_attribute_a_skipped_connections_final_close_to_the_previous_socket() {
        use futures::SinkExt;
        use tokio_tungstenite::tungstenite::{
            Message,
            protocol::{CloseFrame, frame::coding::CloseCode},
        };

        with_test_workspace_using(
            module_path!(),
            "receipt_does_not_attribute_a_skipped_connections_final_close_to_the_previous_socket",
            true,
            |handle, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                let (ctl, mut events, first) = rt.block_on(connect_test_peer(&listener));
                handle
                    .update(cx, |ws, window, cx| {
                        install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                        ws.attachments = Some(crate::attachments::Attachments::new(
                            ctl.clone(),
                            ctl.connection(),
                            ws.shown_id().to_owned(),
                        ));
                        let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                        ws.start_receipt(destination, cx).unwrap();

                        // Hold the three ordered observations until the second socket has already ended.
                        let queued = rt.block_on(async {
                            tokio::time::timeout(Duration::from_secs(5), async {
                                drop(first);
                                let lost = events.recv().await.unwrap();
                                let mut second = accept_test_peer(&listener, true).await;
                                let back = events.recv().await.unwrap();
                                second
                                    .send(Message::Close(Some(CloseFrame {
                                        code: CloseCode::Normal,
                                        reason: "fixture final close".into(),
                                    })))
                                    .await
                                    .unwrap();
                                [lost, back, events.recv().await.unwrap()]
                            })
                            .await
                            .unwrap()
                        });
                        assert!(matches!(queued, [Event::Lost(_), Event::Back { connection: 2, .. }, Event::Gone(_)]));
                        assert!(!ctl.is_up());
                        for event in queued {
                            ws.on_event(event, window, cx);
                        }
                        assert_eq!(ws.accepted_epoch(), 1, "the closed socket must not be installed");
                        assert!(matches!(ws.status(), Link::Failed(_)));
                        assert_eq!(phases(ws), ["connected C1", "control lost C1"]);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_records_local_disconnect_and_pause() {
        with_test_clipboard_workspace(module_path!(), "receipt_records_local_disconnect_and_pause", |handle, app| {
            for pause in [false, true] {
                let _peer = app.update(|cx| {
                    handle
                        .update(cx, |ws, window, cx| {
                            let peer = install_test_terminal_peer(ws);
                            ws.local_server = ws.endpoint().to_owned(); // No fallback host on pause.
                            let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                            ws.start_receipt(destination, cx).unwrap();
                            assert_eq!(phases(ws), ["connected C1"]);
                            if pause {
                                ws.pause_active_connection("Fixture".into(), window, cx);
                            } else {
                                assert!(crate::host_link::disconnect(ws.endpoint()));
                                ws.host_links_changed(cx);
                            }
                            peer
                        })
                        .unwrap()
                });
                app.read(|cx| {
                    let ws = handle.read(cx).unwrap();
                    assert!(matches!(
                        (ws.status(), pause),
                        (Link::Disconnected { .. }, false) | (Link::Paused { .. }, true)
                    ));
                    assert_eq!(phases(ws), ["connected C1", "disconnected"]);
                });
            }
        });
    }

    fn arm_then_close_diagnostics(handle: WindowHandle<Workspace>, cx: &mut App) {
        handle
            .update(cx, |ws, window, cx| {
                ws.command_in(Command::Diagnostics, window, cx);
                ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
            })
            .unwrap();
        let diag = cx
            .windows()
            .into_iter()
            .find_map(|w| w.downcast::<crate::diagnostics_window::DiagnosticsWindow>())
            .unwrap();
        diag.update(cx, |_, window, _| window.remove_window()).unwrap();
        assert!(handle.read(cx).unwrap().receipt_stamp().armed);
    }

    #[::core::prelude::v1::test]
    fn committed_host_switch_erases_recording_even_with_diagnostics_closed() {
        with_test_workspace_then(
            module_path!(),
            "committed_host_switch_erases_recording_even_with_diagnostics_closed",
            true,
            |handle, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
                let path = crate::settings::Settings::settings_path().unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(
                    &path,
                    json!({"remote_hosts": [
                        {"id": "fixture-b", "name": "Host B", "address": endpoint}
                    ]})
                    .to_string(),
                )
                .unwrap();
                let old = handle.entity(cx).unwrap();
                handle
                    .update(cx, |ws, _, _| {
                        ws.rt = rt.handle().clone();
                        ws.settings = crate::settings::Settings::load_from_path(&path);
                    })
                    .unwrap();
                arm_then_close_diagnostics(handle, cx);
                handle
                    .update(cx, |ws, _, cx| {
                        ws.switches.host = Some(PendingHostSwitch {
                            seq: 1,
                            address: endpoint.clone(),
                            remote_control_host: ws.settings.remote_control_source(&ws.local_server, &endpoint),
                            target: session::HostTarget::Default,
                            intent: SwitchIntent::Chosen,
                            handle: rt.spawn(std::future::pending()),
                            sidebar_close: None,
                            notification_raise: None,
                        });
                        ws.on_msg(
                            Msg::HostSwitchReady {
                                folder_notice: None,
                                attach_outcome: None,
                                seq: 1,
                                host_name: "Host B".into(),
                                attached: session::AttachedHost {
                                    server: endpoint.clone(),
                                    instance_id: None,
                                    connection: ctl.connection(),
                                    ctl,
                                    events,
                                    session_id: "fixture-b".into(),
                                    view: json!({}),
                                    sessions: Vec::new(),
                                    seq: 0,
                                },
                                list_at: std::time::Instant::now(),
                            },
                            cx,
                        );
                    })
                    .unwrap();
                move |cx| {
                    let _fixture = (rt, listener, peer);
                    let new = handle.entity(cx).unwrap();
                    assert_ne!(new.entity_id(), old.entity_id());
                    assert_eq!(new.read(cx).endpoint(), endpoint);
                    assert!(old.read(cx).copy_receipt().is_none());
                    assert!(new.read(cx).copy_receipt().is_none());
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn same_host_root_replacement_erases_recording_even_with_diagnostics_closed() {
        with_test_clipboard_workspace(
            module_path!(),
            "same_host_root_replacement_erases_recording_even_with_diagnostics_closed",
            |_, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
                let endpoint = format!("unix://{}/private-fixture.sock", std::env::var("HOME").unwrap());
                let (handle, old) = app.update(|cx| {
                    let handle = cx
                        .open_window_sync(WindowOptions::default(), |window, cx| {
                            cx.new(|cx| test_workspace_root_at(rt.handle(), &endpoint, window, cx))
                        })
                        .unwrap();
                    let old = handle.entity(cx).unwrap();
                    arm_then_close_diagnostics(handle, cx);
                    assert!(crate::host_link::disconnect(&endpoint));
                    handle.update(cx, |ws, _, cx| ws.host_links_changed(cx)).unwrap();
                    (handle, old)
                });
                app.update(|cx| {
                    handle
                        .update(cx, |ws, window, cx| {
                            assert!(matches!(ws.status(), Link::Disconnected { .. }));
                            ws.reopen_host(Opening::Pick(Some("fixture".into())), window, cx);
                        })
                        .unwrap();
                });
                app.read(|cx| {
                    let new = handle.entity(cx).unwrap();
                    assert_ne!(new.entity_id(), old.entity_id());
                    assert_eq!(old.read(cx).endpoint(), new.read(cx).endpoint());
                    assert!(old.read(cx).copy_receipt().is_none());
                    assert!(new.read(cx).copy_receipt().is_none());
                });
            },
        );
    }
}
