//! The window's terminal inbox, installed followers, mirrors, errors and resize candidates.
//!
//! The inbox is the queue the window's data pump reads. Its generation changes
//! only when the window starts a new inbox, after a fresh server client or a
//! session switch. An install names one follower of a block within an inbox: a
//! block can leave the view and come back with the same ID while the inbox
//! still holds its old follower's output, so neither the block ID nor the
//! generation alone says whether a message is current.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use rex_core::{pane::Pane, stream::DataMsg, view::BlockLocation};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use super::{InstallId, StreamData};
use crate::{
    term::{PresentedTerm, Term, TerminalSize},
    workspace::{SurfaceKey, connection_receipt::StreamBinding},
};

/// Quiet interval for grouping resize offers during a drag or animation.
pub(in crate::workspace) const RESIZE_SETTLE: Duration = Duration::from_millis(90);

#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub(super) enum SizeDecision {
    Wait,
    RedrawAfter(u64),
    Send,
}

struct SizeCandidate {
    size: TerminalSize,
    since: Instant,
    wake: u64,
}

struct SizePresentation {
    // Keep the last presenter when hidden, without authorizing its frames.
    key: SurfaceKey,
    visible: bool,
    handoff: bool,
    location: Option<BlockLocation>,
}

/// The generation of a new inbox and the receiver the window's pump reads.
pub(in crate::workspace) type Inbox = (u64, mpsc::UnboundedReceiver<StreamData>);

pub(crate) struct TerminalStreams {
    /// One follower per followed block. An entry means installed, even after
    /// its stream ends, so the error shows instead of a reconnect loop.
    streams: HashMap<String, InstalledStream>,
    /// A new follower doesn't have a mirror until Open; a retained mirror
    /// can outlive its follower while the window reattaches.
    terms: HashMap<String, Term>,
    term_errors: HashMap<String, String>,
    /// The error Rex gave with each block's `child_exited` event. The
    /// stream's own record carries only the code, which is -1 for a signal.
    /// It outlives the mirror, so a reattached pane still knows.
    exit_errors: HashMap<String, String>,
    // A candidate may outlive a mirror, but cannot size a pane without one.
    settling: HashMap<String, SizeCandidate>,
    next_size_wake: u64,
    size_presenters: HashMap<String, SizePresentation>,
    /// Blocks the server closed, which must not get a new follower from a
    /// frame drawn before the view without them arrives. Kept apart from
    /// `streams` because these blocks have no follower.
    closed: HashSet<String>,
    generation: u64,
    inbox: mpsc::UnboundedSender<StreamData>,
}

struct InstalledStream {
    /// The follower runs until the last clone of this sender is dropped. A
    /// pending repair may hold one for a moment; queued output holds none.
    cancel: watch::Sender<()>,
    install: InstallId,
    receipt: StreamBinding,
}

/// What a start hands to the follower it spawns.
pub(in crate::workspace) struct Follower {
    install: InstallId,
    inbox: mpsc::UnboundedSender<StreamData>,
}

impl Follower {
    /// Delivers to the inbox the follower was started on, tagged with its install.
    pub(in crate::workspace) fn sink(self) -> impl Fn(DataMsg) -> Option<()> + Send + Sync + 'static {
        let Self { install, inbox } = self;
        move |message| inbox.send(StreamData { install, message }).ok()
    }
}

/// A follower a start spawned, with the receipt binding its observer reports to.
pub(in crate::workspace) struct Started {
    pub(in crate::workspace) cancel: watch::Sender<()>,
    pub(in crate::workspace) receipt: StreamBinding,
}

/// Names the installation a repair was asked for. It keeps that follower
/// running until the repair is answered, and can't stand for its replacement.
pub struct FollowerHandle(watch::Sender<()>);

#[cfg(test)]
impl FollowerHandle {
    pub(in crate::workspace) fn same(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

/// A successful Open, installed after the root forgets the old Find/Copy pins.
#[must_use]
pub(super) struct PreparedOpen {
    block: String,
    term: Term,
}

impl PreparedOpen {
    pub(super) fn block(&self) -> &str {
        &self.block
    }
}

impl TerminalStreams {
    pub(in crate::workspace) fn new() -> (Self, Inbox) {
        let (inbox, rx) = mpsc::unbounded_channel();
        let streams = Self {
            streams: HashMap::new(),
            terms: HashMap::new(),
            term_errors: HashMap::new(),
            exit_errors: HashMap::new(),
            settling: HashMap::new(),
            next_size_wake: 0,
            size_presenters: HashMap::new(),
            closed: HashSet::new(),
            generation: 0,
            inbox,
        };
        (streams, (0, rx))
    }

    pub(crate) fn get(&self, block: &str) -> Option<&Term> {
        self.terms.get(block)
    }

    pub(crate) fn contains(&self, block: &str) -> bool {
        self.terms.contains_key(block)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &Term)> {
        self.terms.iter()
    }

    /// One mirror, lent for presentation only.
    pub(crate) fn present(&mut self, block: &str) -> Option<PresentedTerm<'_>> {
        self.terms.get_mut(block).map(PresentedTerm::new)
    }

    /// Every mirror, lent for presentation only, in no particular order.
    pub(crate) fn present_each(&mut self) -> impl Iterator<Item = (&str, PresentedTerm<'_>)> {
        self.terms.iter_mut().map(|(block, term)| (block.as_str(), PresentedTerm::new(term)))
    }

    pub(in crate::workspace) fn error(&self, block: &str) -> Option<&str> {
        self.term_errors.get(block).map(String::as_str)
    }

    pub(crate) fn program_exited(&mut self, block: &str, error: Option<&str>) {
        match error {
            Some(error) => self.exit_errors.insert(block.to_owned(), error.to_owned()),
            None => self.exit_errors.remove(block),
        };
    }

    /// A new program runs in `block`, so the last one's error no longer applies.
    pub(crate) fn program_started(&mut self, block: &str) {
        self.exit_errors.remove(block);
    }

    /// Why `block`'s program ended, such as "signal: terminated", if Rex said.
    pub(crate) fn exit_error(&self, block: &str) -> Option<&str> {
        self.exit_errors.get(block).map(String::as_str)
    }

    /// Prepare and install in one foreground turn, with presentation cleanup in between.
    pub(super) fn prepare_open(
        &mut self,
        block: String,
        nonce: u64,
        theme: &Value,
        bold_bright: bool,
    ) -> Option<PreparedOpen> {
        let anchor = self.get(&block).and_then(|term| term.pane.scroll_anchor());
        self.stage_open(block, Pane::reopen(nonce, anchor), theme, bold_bright)
    }

    fn stage_open(
        &mut self,
        block: String,
        pane: anyhow::Result<Pane>,
        theme: &Value,
        bold_bright: bool,
    ) -> Option<PreparedOpen> {
        match pane {
            Ok(pane) => {
                self.term_errors.remove(&block);
                let mut term = Term::new(pane);
                term.set_theme(theme);
                term.set_bold_bright(bold_bright);
                // A fresh snapshot still follows the same PTY.
                if let Some(size) = self.get(&block).and_then(Term::requested_size) {
                    term.record_size_request(size);
                }
                Some(PreparedOpen { block, term })
            }
            Err(err) => {
                self.term_errors.insert(block, format!("{err:#}"));
                None
            }
        }
    }

    pub(super) fn install_open(&mut self, open: PreparedOpen) {
        self.terms.insert(open.block, open.term);
    }

    pub(super) fn feed_chunk(&mut self, block: &str, bytes: &[u8], restored: impl FnOnce(&Pane)) {
        let Some(term) = self.terms.get_mut(block) else { return };
        #[cfg(feature = "terminal-bench")]
        let timer = crate::terminal_bench::Phase::Feed.start();
        term.pane.feed_with_snapshot(bytes, restored);
        term.after_output();
        #[cfg(feature = "terminal-bench")]
        drop(timer);
        if !term.pane.ready()
            && let Some(error) = &term.pane.error
        {
            self.term_errors.entry(block.to_owned()).or_insert_with(|| error.clone());
        }
    }

    pub(in crate::workspace) fn refresh_display_frame(&mut self, block: &str, now_ms: u64) {
        if let Some(term) = self.terms.get_mut(block).filter(|term| term.pane.ready()) {
            term.refresh_display_frame(now_ms);
        }
    }

    pub(super) fn ended(&mut self, block: String, why: String) {
        let snapshot_error = self.get(&block).filter(|t| !t.pane.ready()).and_then(|t| t.pane.error.as_ref());
        // A rejected snapshot explains the blank pane better than the stream ending.
        if snapshot_error.is_none() || self.term_errors.get(&block) != snapshot_error {
            self.term_errors.insert(block, why);
        }
    }

    pub(super) fn has_unsized_mirror(&self, block: &str) -> bool {
        self.get(block).is_some_and(|t| t.requested_size().is_none())
    }

    pub(in crate::workspace) fn has_ready_sized_mirror(&self, block: &str) -> bool {
        self.get(block).is_some_and(|t| t.pane.ready() && t.requested_size().is_some())
    }

    pub(in crate::workspace) fn set_size_presenters(
        &mut self,
        mut next: HashMap<&str, (SurfaceKey, Option<BlockLocation>)>,
    ) {
        let presenters = &mut self.size_presenters;
        self.settling.retain(|block, _| {
            next.get(block.as_str()).map(|(key, _)| *key)
                == presenters.get(block).filter(|state| state.visible).map(|state| state.key)
        });
        for (block, state) in presenters.iter_mut() {
            if let Some((key, location)) = next.remove(block.as_str()) {
                state.handoff |= state.key != key;
                state.key = key;
                state.visible = true;
                state.location = location;
            } else {
                state.visible = false;
                state.location = None;
            }
        }
        presenters.extend(next.into_iter().map(|(block, (key, location))| {
            (block.to_owned(), SizePresentation { key, visible: true, handoff: false, location })
        }));
    }

    pub(super) fn size_offer(&self, block: &str, key: SurfaceKey) -> Option<(bool, Option<BlockLocation>)> {
        let state = self.size_presenters.get(block)?;
        (state.visible && state.key == key).then_some((state.handoff, state.location))
    }

    pub(in crate::workspace) fn finish_size_handoff(&mut self, block: &str) {
        if let Some(state) = self.size_presenters.get_mut(block) {
            state.handoff = false;
        }
    }

    pub(in crate::workspace) fn size_is_settled(&self, block: &str, key: SurfaceKey, size: TerminalSize) -> bool {
        self.size_offer(block, key).is_some_and(|(handoff, _)| !handoff)
            && !self.settling.contains_key(block)
            && self.get(block).and_then(Term::requested_size) == Some(size)
    }

    pub(super) fn awaits_size_wake(&self, block: &str, wake: u64) -> bool {
        self.settling.get(block).is_some_and(|candidate| candidate.wake == wake)
    }

    pub(in crate::workspace) fn cancel_surface_sizes(&mut self, key: SurfaceKey) {
        self.settling
            .retain(|block, _| self.size_presenters.get(block).is_none_or(|state| !state.visible || state.key != key));
    }

    /// Only check ownership for an unchanged-size reclaim, and only sample the
    /// redraw clock if the offer still needs to settle after that check.
    pub(super) fn consider_size(
        &mut self,
        block: &str,
        size: TerminalSize,
        immediate: bool,
        now: impl FnOnce() -> Instant,
        needs_claim: impl FnOnce() -> bool,
    ) -> SizeDecision {
        if size.grid.0 == 0 || size.grid.1 == 0 || size.cell.0 == 0 || size.cell.1 == 0 {
            self.cancel_size_candidate(block);
            return SizeDecision::Wait;
        }
        let Some(term) = self.get(block) else { return SizeDecision::Wait };
        if term.requested_size() == Some(size) && !needs_claim() {
            self.cancel_size_candidate(block);
            return SizeDecision::Wait;
        }
        if !immediate {
            let now = now();
            match self.settling.get(block) {
                Some(candidate) if candidate.size == size => {
                    if now.duration_since(candidate.since) < RESIZE_SETTLE {
                        return SizeDecision::Wait;
                    }
                }
                _ => {
                    self.next_size_wake += 1;
                    let wake = self.next_size_wake;
                    self.settling.insert(block.to_owned(), SizeCandidate { size, since: now, wake });
                    return SizeDecision::RedrawAfter(wake);
                }
            }
        }
        self.cancel_size_candidate(block);
        SizeDecision::Send
    }

    /// A send decision alone isn't a request: the root must still have live control.
    pub(super) fn record_size_request(&mut self, block: &str, size: TerminalSize) {
        if let Some(term) = self.terms.get_mut(block) {
            term.record_size_request(size);
        }
    }

    pub(in crate::workspace) fn reset_requested(&mut self) {
        for term in self.terms.values_mut() {
            term.forget_size_request();
        }
    }

    pub(in crate::workspace) fn cancel_size_candidate(&mut self, block: &str) {
        self.settling.remove(block);
    }

    pub(in crate::workspace) fn retain_size_candidates(&mut self, alive: &HashSet<&str>) {
        self.settling.retain(|block, _| alive.contains(block.as_str()));
    }

    pub(in crate::workspace) fn clear_size_candidates(&mut self) {
        self.settling.clear();
    }

    pub(in crate::workspace) fn follows(&self, block: &str) -> bool {
        self.streams.contains_key(block)
    }

    pub(in crate::workspace) fn is_suppressed(&self, block: &str) -> bool {
        self.closed.contains(block)
    }

    /// Whether a pump started for `generation` still reads the current inbox.
    pub(in crate::workspace) fn accepts_inbox(&self, generation: u64) -> bool {
        self.generation == generation
    }

    /// Whether `data` came from the follower now installed for its block.
    /// The inbox generation covers a fresh client or a switch; this covers a
    /// block reinstalled within one inbox.
    pub(in crate::workspace) fn sent_by_installed(&self, data: &StreamData) -> bool {
        self.streams.get(data.block()).is_some_and(|s| s.install == data.install)
    }

    pub(in crate::workspace) fn bind_current_receipts(&self, mut bind: impl FnMut(&StreamBinding)) {
        for stream in self.streams.values() {
            bind(&stream.receipt);
        }
    }

    pub(in crate::workspace) fn repair_handle(&self, block: &str) -> Option<FollowerHandle> {
        self.streams.get(block).map(|s| FollowerHandle(s.cancel.clone()))
    }

    /// Whether `handle` still names the follower installed for `block`.
    pub(in crate::workspace) fn holds(&self, block: &str, handle: &FollowerHandle) -> bool {
        self.streams.get(block).is_some_and(|current| current.cancel.same_channel(&handle.0))
    }

    /// Installs a follower for `block` unless one is installed or the server
    /// closed the block. `start` runs only then, before this returns, and
    /// declines with `None` when the window can't follow the block.
    pub(in crate::workspace) fn start_if_eligible(
        &mut self,
        block: &str,
        start: impl FnOnce(Follower) -> Option<Started>,
    ) -> bool {
        if self.streams.contains_key(block) || self.closed.contains(block) {
            return false;
        }
        let install = InstallId::next();
        let Some(Started { cancel, receipt }) = start(Follower { install, inbox: self.inbox.clone() }) else {
            return false;
        };
        self.streams.insert(block.to_owned(), InstalledStream { cancel, install, receipt });
        true
    }

    /// Drops just the registration and its receipt. Repair keeps the mirror
    /// and error until the replacement opens; control close forgets them first.
    pub(in crate::workspace) fn retire_follower(&mut self, block: &str) -> bool {
        self.streams.remove(block).is_some()
    }

    /// The server closed `block`. Called before anything else reacts to the
    /// close, so a frame drawn meanwhile can't restart it; the root retires
    /// the follower once the block's other resources are gone.
    pub(in crate::workspace) fn control_closed(&mut self, block: &str) {
        self.closed.insert(block.to_owned());
        self.size_presenters.remove(block);
    }

    /// A control close removes the local picture before forgetting activity
    /// and gestures, which still precede retirement of the follower.
    pub(in crate::workspace) fn forget_closed_mirror(&mut self, block: &str) {
        debug_assert!(self.is_suppressed(block));
        self.terms.remove(block);
        self.term_errors.remove(block);
        self.exit_errors.remove(block);
    }

    /// Keeps terminals in every tab of the view. Closed blocks stay
    /// suppressed: only a new inbox lifts that.
    pub(in crate::workspace) fn retain_in_view(&mut self, alive: &HashSet<&str>) {
        self.streams.retain(|b, _| alive.contains(b.as_str()));
        self.terms.retain(|b, _| alive.contains(b.as_str()));
        self.term_errors.retain(|b, _| alive.contains(b.as_str()));
        self.exit_errors.retain(|b, _| alive.contains(b.as_str()));
        self.size_presenters.retain(|b, _| alive.contains(b.as_str()));
    }

    /// Stop following and drop the local picture, without changing the inbox
    /// or the close fence. There is no installation to accept queued output.
    pub(in crate::workspace) fn disconnect_here(&mut self) {
        self.release_terminals();
    }

    /// Release the old session's terminals before clearing interaction state
    /// and starting the new session's inbox.
    pub(in crate::workspace) fn retire_for_switch(&mut self) {
        self.release_terminals();
        self.size_presenters.clear();
        self.exit_errors.clear();
    }

    fn release_terminals(&mut self) {
        self.streams.clear();
        self.terms.clear();
        self.term_errors.clear();
    }

    /// A new client knows nothing of the old followers, closes or errors,
    /// but the last picture stays while the window reattaches.
    pub(in crate::workspace) fn fresh_client(&mut self) -> Inbox {
        self.closed.clear();
        self.streams.clear();
        let inbox = self.rotate_inbox();
        self.term_errors.clear();
        inbox
    }

    /// The old session has already retired. A new inbox also lets a restored
    /// session follow its previously closed blocks again.
    pub(in crate::workspace) fn renew_for_switch(&mut self) -> Inbox {
        debug_assert!(self.streams.is_empty() && self.terms.is_empty() && self.term_errors.is_empty());
        self.closed.clear();
        self.rotate_inbox()
    }

    fn rotate_inbox(&mut self) -> Inbox {
        self.generation += 1;
        let (inbox, rx) = mpsc::unbounded_channel();
        self.inbox = inbox;
        (self.generation, rx)
    }
}

/// Sends as one installed follower, for fixtures that stand in for a stream.
#[cfg(test)]
pub(in crate::workspace) struct TestFollower {
    install: InstallId,
    inbox: mpsc::UnboundedSender<StreamData>,
}

#[cfg(test)]
impl TestFollower {
    pub(in crate::workspace) fn install(&self) -> InstallId {
        self.install
    }

    pub(in crate::workspace) fn data(&self, message: DataMsg) -> StreamData {
        StreamData { install: self.install, message }
    }

    pub(in crate::workspace) fn send(&self, message: DataMsg) {
        self.inbox.send(self.data(message)).unwrap();
    }
}

#[cfg(test)]
impl TerminalStreams {
    /// Installs a follower with no stream behind it, replacing any other, so
    /// a fixture can feed the block without a data socket.
    pub(in crate::workspace) fn install_test_follower(&mut self, block: &str) -> TestFollower {
        let stream = InstalledStream {
            cancel: watch::channel(()).0,
            install: InstallId::next(),
            receipt: StreamBinding::default(),
        };
        self.streams.insert(block.to_owned(), stream);
        self.test_follower(block)
    }

    pub(in crate::workspace) fn test_follower(&self, block: &str) -> TestFollower {
        TestFollower { install: self.streams[block].install, inbox: self.inbox.clone() }
    }

    pub(in crate::workspace) fn test_observer(&self, block: &str) -> rex_core::stream::Observer {
        self.streams[block].receipt.observer()
    }

    pub(in crate::workspace) fn installed_count(&self) -> usize {
        self.streams.len()
    }

    pub(in crate::workspace) fn inbox_generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn install_fixture(&mut self, block: &str, pane: Pane) {
        self.terms.insert(block.to_owned(), Term::new(pane));
    }

    pub(in crate::workspace) fn install_sized_fixture(&mut self, block: &str, pane: Pane, requested: (u16, u16)) {
        self.install_fixture(block, pane);
        self.record_size_request(block, TerminalSize { grid: requested, cell: (8, 20) });
    }

    pub(in crate::workspace) fn pending_grid(&self, block: &str) -> Option<(u16, u16)> {
        self.settling.get(block).map(|candidate| candidate.size.grid)
    }

    pub(in crate::workspace) fn pending_size_candidates(&self) -> HashMap<String, (TerminalSize, Instant, u64)> {
        // The wake token detects a replacement even when the simulated clock hasn't moved.
        self.settling
            .iter()
            .map(|(block, candidate)| (block.clone(), (candidate.size, candidate.since, candidate.wake)))
            .collect()
    }

    /// Lets a fixture change the local encoder before workspace recovery sees it.
    pub(crate) fn feed_fixture_locally(&mut self, block: &str, bytes: &[u8]) {
        self.terms.get_mut(block).expect("fixture mirror installed").pane.feed_local(bytes);
    }

    /// Lets a fixture reuse closed blocks in its next case without a new inbox.
    pub(in crate::workspace) fn lift_test_tombstones(&mut self) {
        self.closed.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        collections::HashSet,
        time::{Duration, Instant},
    };

    use rex_core::{pane::Pane, stream::DataMsg};
    use serde_json::Value;
    use tokio::sync::{mpsc, watch};

    use super::{
        Follower, RESIZE_SETTLE, SizeDecision, Started, StreamBinding, StreamData, TerminalSize, TerminalStreams,
    };

    type Sink = Box<dyn Fn(DataMsg) -> Option<()>>;

    fn chunk(block: &str) -> DataMsg {
        DataMsg::Chunk { block: block.into(), bytes: b"x".to_vec() }
    }

    /// Starts `block`, keeping the follower's cancel receiver and its sink.
    fn start(streams: &mut TerminalStreams, block: &str) -> Option<(watch::Receiver<()>, Sink)> {
        let mut kept = None;
        let started = streams.start_if_eligible(block, |follower: Follower| {
            let (cancel, rx) = watch::channel(());
            kept = Some((rx, Box::new(follower.sink()) as Sink));
            Some(Started { cancel, receipt: StreamBinding::default() })
        });
        assert_eq!(started, kept.is_some());
        kept
    }

    fn received(rx: &mut mpsc::UnboundedReceiver<StreamData>) -> Vec<StreamData> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn repeated_starts_run_the_factory_once() {
        let (mut streams, _inbox) = TerminalStreams::new();
        let calls = Cell::new(0);
        let declined = |_: Follower| {
            calls.set(calls.get() + 1);
            None
        };
        assert!(!streams.start_if_eligible("a", declined));
        assert!(!streams.follows("a"), "a declined start installs nothing");
        for _ in 0..3 {
            streams.start_if_eligible("a", |_| {
                calls.set(calls.get() + 1);
                Some(Started { cancel: watch::channel(()).0, receipt: StreamBinding::default() })
            });
        }
        assert_eq!(calls.get(), 2);
        assert!(streams.follows("a"));
        assert_eq!(streams.installed_count(), 1);
    }

    #[test]
    fn a_closed_block_stays_suppressed_until_a_new_inbox() {
        let (mut streams, _inbox) = TerminalStreams::new();
        let _a = start(&mut streams, "a").unwrap();
        streams.control_closed("a");
        assert!(streams.is_suppressed("a"));
        assert!(streams.follows("a"), "the root retires the follower after the block's other resources");
        streams.forget_closed_mirror("a");
        assert!(streams.retire_follower("a"));
        assert!(start(&mut streams, "a").is_none());
        streams.retain_in_view(&HashSet::from(["a"]));
        assert!(start(&mut streams, "a").is_none(), "a view does not lift the tombstone");
        streams.disconnect_here();
        assert!(streams.is_suppressed("a"), "nor does letting go of the connection");

        streams.retire_for_switch();
        let (generation, _rx) = streams.renew_for_switch();
        assert!(!streams.is_suppressed("a"));
        assert!(streams.accepts_inbox(generation));
        let _a = start(&mut streams, "a").unwrap();
        streams.control_closed("a");
        streams.fresh_client();
        assert!(!streams.is_suppressed("a") && !streams.follows("a"));
    }

    #[test]
    fn a_view_keeps_only_its_terminals_in_every_tab() {
        let (mut streams, _inbox) = TerminalStreams::new();
        let kept: Vec<_> = ["shown", "hidden", "gone"].map(|b| start(&mut streams, b).unwrap()).into();
        streams.retain_in_view(&HashSet::from(["shown", "hidden"]));
        assert!(streams.follows("shown") && streams.follows("hidden") && !streams.follows("gone"));
        assert!(kept[2].0.has_changed().is_err(), "the dropped follower is cancelled");
        assert!(kept[..2].iter().all(|(rx, _)| rx.has_changed().is_ok()));
    }

    #[test]
    fn a_reinstalled_block_rejects_its_old_followers_output() {
        let (mut streams, (_, mut rx)) = TerminalStreams::new();
        let (_old_cancel, old) = start(&mut streams, "a").unwrap();
        old(chunk("a")).unwrap();
        let handle = streams.repair_handle("a").unwrap();
        assert!(streams.holds("a", &handle));
        assert!(streams.retire_follower("a"));
        let (_cancel, new) = start(&mut streams, "a").unwrap();
        assert!(!streams.holds("a", &handle), "a stale repair can't name the replacement");
        old(chunk("a")).unwrap();
        new(chunk("a")).unwrap();
        let accepted: Vec<bool> = received(&mut rx).iter().map(|d| streams.sent_by_installed(d)).collect();
        assert_eq!(accepted, [false, false, true]);
    }

    #[test]
    fn a_new_inbox_rejects_everything_from_the_old_one() {
        for fresh in [false, true] {
            let (mut streams, (first, mut old_rx)) = TerminalStreams::new();
            let (_cancel, old) = start(&mut streams, "a").unwrap();
            for message in [DataMsg::Open { block: "a".into(), nonce: 1 }, chunk("a")] {
                old(message).unwrap();
            }
            let (generation, mut rx) = if fresh {
                streams.fresh_client()
            } else {
                streams.retire_for_switch();
                streams.renew_for_switch()
            };
            assert_eq!(generation, first + 1);
            assert!(!streams.accepts_inbox(first) && streams.accepts_inbox(generation));
            assert_eq!(streams.installed_count(), 0);
            let (_cancel, new) = start(&mut streams, "a").unwrap();
            old(DataMsg::Closed { block: "a".into(), why: "late".into() }).unwrap();
            new(chunk("a")).unwrap();
            assert!(received(&mut old_rx).iter().all(|d| !streams.sent_by_installed(d)), "fresh: {fresh}");
            assert!(received(&mut rx).iter().all(|d| streams.sent_by_installed(d)), "fresh: {fresh}");
        }
    }

    fn size(grid: (u16, u16)) -> TerminalSize {
        TerminalSize { grid, cell: (8, 20) }
    }

    #[test]
    fn a_size_candidate_is_not_a_request() {
        use SizeDecision::{RedrawAfter, Send, Wait};
        let (mut streams, _) = TerminalStreams::new();
        let block = "pane";
        let sent = (80, 24);
        let a = size((84, 24));
        let b = size((83, 25));
        let t = Instant::now();
        let early = RESIZE_SETTLE - Duration::from_millis(1);
        let changed_at = t + early;
        let settled_at = changed_at + RESIZE_SETTLE;
        let no_claim = || false;
        let no_clock = || panic!("do not sample the clock unless the offer needs to settle");
        streams.install_sized_fixture(block, Pane::new(0).unwrap(), sent);

        assert_eq!(streams.consider_size(block, a, false, || t, no_claim), RedrawAfter(1));
        assert_eq!(streams.consider_size(block, b, false, || changed_at, no_claim), RedrawAfter(2));
        assert!(!streams.awaits_size_wake(block, 1));
        assert_eq!(streams.consider_size(block, b, false, || changed_at + early, no_claim), Wait);
        assert_eq!(streams.get(block).unwrap().requested_grid(), Some(sent));
        assert_eq!(streams.consider_size(block, b, false, || settled_at, no_claim), Send);
        assert_eq!(streams.pending_grid(block), None);
        assert_eq!(streams.get(block).unwrap().requested_grid(), Some(sent), "control may not be up");
        assert_eq!(streams.consider_size(block, b, false, || settled_at, no_claim), RedrawAfter(3));
        assert_eq!(streams.consider_size(block, b, true, no_clock, no_claim), Send);
        streams.record_size_request(block, b);
        assert_eq!(streams.consider_size(block, b, false, no_clock, no_claim), Wait);
        assert_eq!(streams.pending_grid(block), None);

        assert_eq!(streams.consider_size(block, a, false, || settled_at, no_claim), RedrawAfter(4));
        assert_eq!(streams.consider_size(block, b, false, no_clock, no_claim), Wait);
        assert_eq!(streams.pending_grid(block), None);
        assert_eq!(
            streams.consider_size(block, b, false, || settled_at, || true),
            RedrawAfter(5),
            "unchanged size can still claim"
        );
        assert_eq!(streams.consider_size(block, size((0, b.grid.1)), false, no_clock, no_claim), Wait);
        assert_eq!(streams.pending_grid(block), None);
        assert_eq!(streams.consider_size(block, b, false, || settled_at, || true), RedrawAfter(6));
    }

    #[test]
    fn a_same_grid_reclaim_can_settle_during_the_claim_check() {
        let (mut streams, _) = TerminalStreams::new();
        let block = "pane";
        let grid = (84, 24);
        let start = Instant::now();
        streams.install_sized_fixture(block, Pane::new(0).unwrap(), grid);
        assert_eq!(streams.consider_size(block, size(grid), false, || start, || true), SizeDecision::RedrawAfter(1));

        let deadline = start + RESIZE_SETTLE;
        let clock = std::cell::Cell::new(deadline - Duration::from_millis(1));
        let needs_claim = || {
            clock.set(deadline);
            true
        };
        assert_eq!(streams.consider_size(block, size(grid), false, || clock.get(), needs_claim), SizeDecision::Send);
        assert_eq!(streams.pending_grid(block), None);
    }

    #[test]
    fn nonzero_offers_without_a_mirror_leave_an_existing_candidate_alone() {
        let (mut streams, _) = TerminalStreams::new();
        let block = "pane";
        let grid = (84, 24);
        let t = Instant::now();
        let no_claim = || panic!("do not consult ownership without a matching request");
        let no_clock = || panic!("do not sample the clock without a mirror");
        streams.install_fixture(block, Pane::new(0).unwrap());
        assert_eq!(streams.consider_size(block, size(grid), false, || t, no_claim), SizeDecision::RedrawAfter(1));
        streams.disconnect_here();
        assert!(!streams.contains(block));
        assert_eq!(streams.pending_grid(block), Some(grid));
        assert_eq!(streams.consider_size(block, size((82, 24)), false, no_clock, no_claim), SizeDecision::Wait);
        assert_eq!(streams.pending_grid(block), Some(grid));
        assert_eq!(streams.consider_size(block, size((82, 0)), false, no_clock, no_claim), SizeDecision::Wait);
        assert_eq!(streams.pending_grid(block), None);
    }

    #[test]
    fn open_failure_keeps_the_old_mirror_and_only_a_recorded_rejection_outlives_close() {
        let (mut streams, _) = TerminalStreams::new();
        let block = "pane";
        let theme = &Value::Null;
        let open = streams.prepare_open(block.into(), 1, theme, false).unwrap();
        streams.install_open(open);
        let last = TerminalSize { grid: (90, 32), cell: (9, 17) };
        streams.record_size_request(block, last);
        streams.feed_chunk(block, b"not a snapshot", |_| panic!("invalid snapshot"));
        let snapshot_error = streams.error(block).unwrap().to_owned();
        assert_eq!(streams.get(block).unwrap().pane.error.as_deref(), Some(snapshot_error.as_str()));
        streams.ended(block.into(), "stream ended".into());
        assert_eq!(streams.error(block), Some(snapshot_error.as_str()));

        let failed = streams.stage_open(block.into(), Err(anyhow::anyhow!("allocation failed")), theme, false);
        assert!(failed.is_none());
        assert_eq!(streams.error(block), Some("allocation failed"));
        let old = streams.get(block).unwrap();
        assert_eq!(old.pane.error.as_deref(), Some(snapshot_error.as_str()));
        assert_eq!(old.requested_grid(), Some((90, 32)));
        streams.feed_chunk(block, b"still corrupt", |_| panic!("invalid snapshot"));
        assert_eq!(streams.error(block), Some("allocation failed"));
        streams.ended(block.into(), "stream ended".into());
        assert_eq!(streams.error(block), Some("stream ended"));

        let ready_to_install = streams.prepare_open(block.into(), 3, theme, false).unwrap();
        assert_eq!(streams.error(block), None);
        assert_eq!(streams.get(block).unwrap().pane.error.as_deref(), Some(snapshot_error.as_str()));
        streams.install_open(ready_to_install);
        let new = streams.get(block).unwrap();
        assert_eq!(new.requested_size(), Some(last));
        assert!(new.pane.error.is_none());
    }

    #[test]
    fn repair_close_view_removal_and_disconnect_release_different_resources() {
        let (mut streams, (generation, _rx)) = TerminalStreams::new();
        let [first, hidden, removed] = ["closed", "hidden", "removed"].map(|block| {
            let (cancel, _sink) = start(&mut streams, block).unwrap();
            streams.install_fixture(block, Pane::new(0).unwrap());
            streams.ended(block.into(), "stream ended".into());
            cancel
        });
        assert!(streams.retire_follower("closed"));
        assert!(first.has_changed().is_err());
        assert!(streams.contains("closed") && streams.error("closed").is_some());
        let (closed, _) = start(&mut streams, "closed").unwrap();
        for first in [true, false] {
            streams.control_closed("closed");
            streams.forget_closed_mirror("closed");
            assert!(streams.error("closed").is_none() && !streams.contains("closed"));
            assert_eq!(closed.has_changed().is_ok(), first);
            assert_eq!(streams.retire_follower("closed"), first);
            assert!(closed.has_changed().is_err());
            assert!(start(&mut streams, "closed").is_none());
        }
        streams.retain_in_view(&HashSet::from(["hidden"]));
        assert!(streams.contains("hidden") && streams.follows("hidden") && streams.error("hidden").is_some());
        assert!(!streams.contains("removed") && !streams.follows("removed") && streams.error("removed").is_none());
        assert!(removed.has_changed().is_err() && hidden.has_changed().is_ok());
        streams.disconnect_here();
        assert!(!streams.contains("hidden") && !streams.follows("hidden") && streams.error("hidden").is_none());
        assert!(hidden.has_changed().is_err());
        assert!(streams.is_suppressed("closed"));
        assert!(streams.accepts_inbox(generation));
    }

    #[test]
    fn a_follower_is_cancelled_with_its_last_holder_not_with_its_queued_output() {
        let (mut streams, (_, mut rx)) = TerminalStreams::new();
        let (cancelled, sink) = start(&mut streams, "a").unwrap();
        let _b = start(&mut streams, "b").unwrap();
        for _ in 0..100 {
            sink(chunk("a")).unwrap();
        }
        let mut bound = 0;
        streams.bind_current_receipts(|_| bound += 1);
        assert_eq!(bound, 2, "one binding per installation, however much output is queued");

        let repair = streams.repair_handle("a").unwrap();
        assert!(streams.retire_follower("a"));
        assert!(cancelled.has_changed().is_ok(), "a pending repair keeps the follower until it's answered");
        drop(repair);
        assert!(cancelled.has_changed().is_err(), "dropping the last holder cancels the follower");
        assert_eq!(received(&mut rx).len(), 100, "queued output survives but holds nothing");
        let mut bound = 0;
        streams.bind_current_receipts(|_| bound += 1);
        assert_eq!(bound, 1);
    }
}
