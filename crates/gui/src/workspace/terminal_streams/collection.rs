//! The one owner of the window's terminal inbox and the followers that feed it.
//!
//! The inbox is the queue the window's data pump reads. Its generation changes
//! only when the window starts a new inbox, after a fresh server client or a
//! session switch. An install names one follower of a block within an inbox: a
//! block can leave the view and come back with the same ID while the inbox
//! still holds its old follower's output, so neither the block ID nor the
//! generation alone says whether a message is current.

use std::collections::{HashMap, HashSet};

use rex_core::stream::DataMsg;
use tokio::sync::{mpsc, watch};

use super::{InstallId, StreamData};
use crate::workspace::connection_receipt::StreamBinding;

/// The generation of a new inbox and the receiver the window's pump reads.
pub(in crate::workspace) type Inbox = (u64, mpsc::UnboundedReceiver<StreamData>);

pub(in crate::workspace) struct TerminalStreams {
    /// One follower per followed block. An entry means installed, even after
    /// its stream ends, so the error shows instead of a reconnect loop.
    streams: HashMap<String, InstalledStream>,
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

impl TerminalStreams {
    pub(in crate::workspace) fn new() -> (Self, Inbox) {
        let (inbox, rx) = mpsc::unbounded_channel();
        let streams = Self { streams: HashMap::new(), closed: HashSet::new(), generation: 0, inbox };
        (streams, (0, rx))
    }

    #[cfg(any(test, feature = "terminal-a11y-viewport-lab"))]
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

    /// Drops `block`'s follower and its receipt binding, for a repair or a
    /// close. Output it already queued stops matching any installation.
    pub(in crate::workspace) fn retire(&mut self, block: &str) -> bool {
        self.streams.remove(block).is_some()
    }

    /// The server closed `block`. Called before anything else reacts to the
    /// close, so a frame drawn meanwhile can't restart it; the root retires
    /// the follower once the block's other resources are gone.
    pub(in crate::workspace) fn control_closed(&mut self, block: &str) {
        self.closed.insert(block.to_owned());
    }

    /// Keeps the followers of terminals in the view, in every tab. Closed
    /// blocks stay suppressed: only a new inbox lifts that.
    pub(in crate::workspace) fn retain_in_view(&mut self, alive: &HashSet<&str>) {
        self.streams.retain(|b, _| alive.contains(b.as_str()));
    }

    /// Drops every follower and keeps the inbox, as when the window lets go
    /// of its connection.
    pub(in crate::workspace) fn retire_all(&mut self) {
        self.streams.clear();
    }

    /// A new server client knows nothing of this one's followers or closes.
    pub(in crate::workspace) fn fresh_client(&mut self) -> Inbox {
        self.renew()
    }

    /// Another session, or the same one restored, starts from a new inbox
    /// with no followers or closed blocks.
    pub(in crate::workspace) fn renew_for_switch(&mut self) -> Inbox {
        self.renew()
    }

    fn renew(&mut self) -> Inbox {
        self.closed.clear();
        self.streams.clear();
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

    /// Lets a fixture reuse closed blocks in its next case without a new inbox.
    pub(in crate::workspace) fn lift_test_tombstones(&mut self) {
        self.closed.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::HashSet};

    use rex_core::stream::DataMsg;
    use tokio::sync::{mpsc, watch};

    use super::{Follower, Started, StreamBinding, StreamData, TerminalStreams};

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
        assert!(streams.retire("a"));
        assert!(start(&mut streams, "a").is_none());
        streams.retain_in_view(&HashSet::from(["a"]));
        assert!(start(&mut streams, "a").is_none(), "a view does not lift the tombstone");
        streams.retire_all();
        assert!(streams.is_suppressed("a"), "nor does letting go of the connection");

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
        assert!(streams.retire("a"));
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
            let (generation, mut rx) = if fresh { streams.fresh_client() } else { streams.renew_for_switch() };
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
        assert!(streams.retire("a"));
        assert!(cancelled.has_changed().is_ok(), "a pending repair keeps the follower until it's answered");
        drop(repair);
        assert!(cancelled.has_changed().is_err(), "dropping the last holder cancels the follower");
        assert_eq!(received(&mut rx).len(), 100, "queued output survives but holds nothing");
        let mut bound = 0;
        streams.bind_current_receipts(|_| bound += 1);
        assert_eq!(bound, 1);
    }
}
