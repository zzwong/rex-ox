//! Terminal input, delivered in the order it was typed.
//!
//! The server doesn't order `block.method` calls: two `write`s sent back to
//! back reach the program in either order, and a `client.key` sent after a
//! `write` usually overtakes it. Each block has one lane per connection.
//! A lane has one `write` in flight at a time and sends the next when the
//! answer comes. Bytes typed meanwhile wait and go together in that next
//! `write`, so fast input costs a round trip per batch rather than per key.
//! Keys don't wait for each other, because the server runs `client.key`
//! calls in the order they arrive, but a key waits for a `write` ahead of it
//! and a `write` waits for the keys ahead of it. A paired key's repeats and
//! release stay in its press's lane. The release waits for the press to
//! reach the terminal, so a dropped press cannot leave an orphan. The next
//! press of that key waits for the queued release, even on another lane.
//!
//! A lane with nothing in flight sends at once, from the caller, so input
//! keeps its place among requests the caller sends after it.
//!
//! An unanswered request may still arrive, so what's waiting behind it is
//! dropped. Queued input never crosses a reconnect: the client has since
//! read the terminal again. The only exception is an unsent mouse release
//! for a confirmed press, after the caller revalidates its pane and mode.
//! A key the server explicitly refused can release the queue only on the
//! same live connection.

use std::{
    collections::{BTreeSet, HashMap, VecDeque, hash_map::Entry},
    sync::{Arc, Mutex, OnceLock},
};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    control::{Control, is_not_submitted, is_outcome_unknown, is_unanswered, rpc_error_code},
    pane::Pane,
    paste::{budget, encoded_len, pieces, split_text},
};

mod mouse;
pub use mouse::{MouseHold, MouseRelease, MouseWrite};
use mouse::{MouseReport, Press as MousePress};

/// The most input a busy lane holds. A server that has stopped answering
/// fails the request in flight at its deadline, which empties the lane;
/// this caps what piles up until then. Input that would go past it is
/// dropped whole, so a paste never arrives in part. Input reaching a lane
/// with nothing waiting is always taken, so the most a lane holds is this
/// plus the largest single paste.
const MOST_QUEUED: usize = 16 << 20;

/// What a waiting key counts for against [`MOST_QUEUED`].
const KEY_SIZE: usize = 128;

// Count even an empty reservation so stalled reads cannot queue unlimited slots.
const RESERVATION_SIZE: usize = size_of::<Item>();
const QUEUE_FULL: &str = "terminal input was dropped: the Rex server is too far behind";
const CONNECTION_LOST: &str = "terminal input was dropped: the connection to the Rex server was lost";
pub const KEY_NOT_SENT: &str = "Key not sent. Wait for Rex to reconnect, then try again.";
pub const KEY_UNCONFIRMED: &str = "Couldn't confirm the key was received. Check the pane before typing it again.";
const KEY_PANE_GONE: &str = "That pane is gone. Focus another pane.";

/// One ordered path for terminal input on a connection. Clones share it.
#[derive(Clone)]
pub struct TerminalInput {
    shared: Arc<Shared>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputFailure {
    NotSubmitted,
    Refused,
    Deadline,
    ReplyLost,
    Unclassified,
    WaitingDiscarded,
}

impl InputFailure {
    fn classify(error: &anyhow::Error) -> Self {
        if is_unanswered(error) {
            Self::Deadline
        } else if is_outcome_unknown(error) {
            Self::ReplyLost
        } else if rpc_error_code(error).is_some() {
            Self::Refused
        } else if is_not_submitted(error) {
            Self::NotSubmitted
        } else {
            Self::Unclassified
        }
    }
}

/// An optional, nonblocking observer of input failures. A capture token is
/// sampled before submission (possibly while the lane is locked) so replies
/// cannot be assigned to a recording that started later.
pub trait InputObserver: Send + Sync + 'static {
    fn capture(&self, connection: u64) -> Option<u64>;
    fn failure(&self, connection: u64, capture: u64, failure: InputFailure);
    /// Acknowledged input can end a failure episode without recording activity.
    fn recovered(&self, _connection: u64, _capture: u64) {}
}

struct Shared {
    ctl: Control,
    rt: Handle,
    report: Box<dyn Fn(String) + Send + Sync>,
    observer: Option<Box<dyn InputObserver>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    closed: bool,
    submissions: u64,
    lanes: HashMap<LaneId, Lane>,
    order: InputOrder,
    /// A failure was reported and nothing has been answered since. A run of
    /// failures is one trouble, such as a server that stopped answering, so
    /// only its first is reported.
    told: bool,
    /// Blocks the server reports unavailable, on one connection.
    unavailable: (u64, BTreeSet<String>),
    /// The server's focused block on the shown connection and session, so a
    /// key routed by server focus is discarded while that block is unavailable.
    focus: Option<(u64, String, Option<String>)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LaneId {
    connection: u64,
    target: LaneTarget,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum LaneTarget {
    Block(String),
    Focus(String),
}

impl LaneId {
    fn block(connection: u64, block_id: &str) -> Self {
        Self { connection, target: LaneTarget::Block(block_id.to_owned()) }
    }

    fn focus(connection: u64, session: &str) -> Self {
        Self { connection, target: LaneTarget::Focus(session.to_owned()) }
    }
}

struct Lane {
    session: String,
    busy: Busy,
    queue: VecDeque<Item>,
    /// What `queue` holds, counted against [`MOST_QUEUED`].
    queued: usize,
    waiting_for_order: bool,
}

enum Busy {
    Idle,
    Write { paste_end: Option<oneshot::Sender<PasteWrite>>, mouse_press: Option<Arc<MousePress>> },
    Keys(usize),
}

enum Item {
    /// Bytes that go in one request. An escape sequence split across two
    /// would reach the program a round trip apart, which can be longer
    /// than it waits for the rest of a sequence.
    Bytes {
        bytes: Vec<u8>,
        len: usize,
        paste_end: Option<oneshot::Sender<PasteWrite>>,
        receipt: Option<oneshot::Sender<()>>,
    },
    Key(QueuedKey),
    Mouse(MouseReport),
    ReservedPaste {
        slot: Arc<()>,
        first: bool,
        finished: oneshot::Sender<PasteWrite>,
    },
    Fence(oneshot::Sender<()>),
}

struct QueuedKey {
    payload: Value,
    pair: KeyPair,
    physical: Option<KeyPosition>,
    ready: Option<Arc<OnceLock<bool>>>,
    submitted: Option<oneshot::Sender<()>>,
    outcome_known: Option<oneshot::Sender<bool>>,
    focus_epoch: Option<u64>,
}

struct KeyPosition {
    code: u32,
    before: Option<u64>,
}

#[derive(Default)]
struct InputOrder {
    // Only releases still in a queue are barriers to re-pressing that physical key.
    pending_releases: HashMap<(u64, u32), BTreeSet<u64>>,
    next: u64,
    finished: u64,
    focus_epoch: u64,
}

impl InputOrder {
    fn enqueue(&mut self, connection: u64, key: &mut QueuedKey) {
        if key.payload["block_id"].is_null() {
            let epoch = key.focus_epoch.get_or_insert(self.focus_epoch);
            if let KeyPair::Press(press) = &key.pair {
                let _ = press.0.focus_epoch.set(*epoch);
            }
        }
        if let Some(position) = &mut key.physical
            && position.before.is_none()
        {
            position.before = Some(self.next);
            if matches!(key.pair, KeyPair::Release(_)) {
                self.pending_releases.entry((connection, position.code)).or_default().insert(self.next);
                self.next += 1;
            }
        }
    }

    fn waits(&self, connection: u64, key: &QueuedKey) -> bool {
        key.physical.as_ref().is_some_and(|position| {
            self.pending_releases
                .get(&(connection, position.code))
                .and_then(BTreeSet::first)
                .is_some_and(|&first| position.before.is_some_and(|before| first < before))
        })
    }

    fn finish_key(&mut self, connection: u64, key: &QueuedKey) {
        if matches!(key.pair, KeyPair::Release(_))
            && let Some(position) = &key.physical
            && let Some(before) = position.before
            && let Entry::Occupied(mut pending) = self.pending_releases.entry((connection, position.code))
        {
            if !pending.get_mut().remove(&before) {
                return;
            }
            if pending.get().is_empty() {
                pending.remove();
            }
            self.finished += 1;
        }
    }
}

enum KeyPair {
    None,
    Press(PendingPress),
    Release(Arc<PressState>),
}

struct PressState {
    focus_epoch: OnceLock<u64>,
    reached_terminal: OnceLock<bool>,
    block: Option<String>,
}

struct PendingPress(Arc<PressState>);

impl Drop for PendingPress {
    fn drop(&mut self) {
        // A press discarded before it gets an answer cannot produce a release.
        let _ = self.0.reached_terminal.set(false);
    }
}

impl QueuedKey {
    fn new(payload: Value, pair: KeyPair, code: Option<u32>, ready: Option<Arc<OnceLock<bool>>>) -> Self {
        Self {
            payload,
            pair,
            physical: code.map(|code| KeyPosition { code, before: None }),
            ready,
            submitted: None,
            outcome_known: None,
            focus_epoch: None,
        }
    }
}

/// Physical key identity for ordering, even if the press does not need a release.
#[derive(Clone, Copy)]
pub struct PhysicalKey {
    pub code: u32,
    pub pair_release: bool,
}

/// Repeats and a one-shot release on the press's lane and connection.
/// A release that outlives server focus must name the original pane.
pub struct KeyHold {
    input: TerminalInput,
    lane: LaneId,
    session: String,
    code: u32,
    press: Arc<PressState>,
    ready: Option<Arc<OnceLock<bool>>>,
}

impl KeyHold {
    pub fn connection(&self) -> u64 {
        self.lane.connection
    }

    pub fn repeat(&self, key: Value, prefix: &[String]) {
        let payload = focus_key_payload(&self.session, key, prefix);
        self.submit(self.held_key(payload, KeyPair::None, self.ready.clone()));
    }

    pub fn release(self, key: Value) {
        if self.press.reached_terminal.get() != Some(&false) {
            let payload = focus_key_payload(&self.session, key, &[]);
            self.submit(self.held_key(payload, KeyPair::Release(self.press.clone()), None));
        }
    }

    pub fn repeat_ordered(&self, key: Value, prefix: &[String]) -> Option<DeferredFocusKey> {
        self.defer(focus_key_payload(&self.session, key, prefix), KeyPair::None)
    }

    pub fn release_ordered(self, key: Value) -> Option<DeferredFocusKey> {
        if self.press.reached_terminal.get() == Some(&false) {
            return None;
        }
        self.defer(focus_key_payload(&self.session, key, &[]), KeyPair::Release(self.press.clone()))
    }

    fn defer(&self, payload: Value, pair: KeyPair) -> Option<DeferredFocusKey> {
        let (sent, submitted) = oneshot::channel();
        let mut job = DeferredFocusKey {
            input: self.input.clone(),
            lane: self.lane.clone(),
            addressed: self.press.block.clone(),
            ready: None,
            submitted: Some(submitted),
            pending: None,
        };
        let mut key = self.held_key(payload, pair, None);
        key.submitted = Some(sent);
        match &self.lane.target {
            LaneTarget::Focus(_) => {
                let ready = Arc::new(OnceLock::new());
                key.ready = Some(ready.clone());
                if !self.submit(key) {
                    return None;
                }
                job.ready = Some(ready);
            }
            LaneTarget::Block(_) => {
                // A paste ahead may need this lane. Reserve only the physical key's
                // order now, so a later release cannot become a barrier to this one.
                self.input.shared.state.lock().unwrap().order.enqueue(self.lane.connection, &mut key);
                job.pending = Some(Box::new((self.session.clone(), key)));
            }
        }
        Some(job)
    }

    fn held_key(&self, mut payload: Value, pair: KeyPair, ready: Option<Arc<OnceLock<bool>>>) -> QueuedKey {
        if let Some(block) = &self.press.block {
            payload["block_id"] = json!(block);
        }
        let mut key = QueuedKey::new(payload, pair, Some(self.code), ready);
        if matches!(key.pair, KeyPair::Release(_)) {
            key.focus_epoch = self.press.focus_epoch.get().copied();
        }
        key
    }

    fn submit(&self, key: QueuedKey) -> bool {
        let shared = &self.input.shared;
        shared.ctl.connection() == self.lane.connection
            && shared.ctl.is_up()
            && shared.submit_to(self.lane.clone(), &self.session, vec![Item::Key(key)])
    }
}

/// A queued key still in the input lane. It may need to wait for a
/// focus request ahead of it. Dropping the handle cancels a key still waiting
/// for that focus request, but not a key already eligible to send.
pub struct DeferredFocusKey {
    input: TerminalInput,
    lane: LaneId,
    addressed: Option<String>,
    ready: Option<Arc<OnceLock<bool>>>,
    submitted: Option<oneshot::Receiver<()>>,
    pending: Option<Box<(String, QueuedKey)>>,
}

pub enum QueuedKeyTarget<'a> {
    Focus,
    Pane(&'a str),
}

impl DeferredFocusKey {
    /// The key's input lane on this connection and session, without resolving server focus.
    pub fn target(&self, connection: u64, session: &str) -> Option<QueuedKeyTarget<'_>> {
        if self.lane.connection != connection {
            return None;
        }
        let same_session = match &self.lane.target {
            LaneTarget::Focus(id) => id == session,
            LaneTarget::Block(_) => self.pending.as_ref().is_some_and(|job| job.0 == session),
        };
        same_session.then(|| self.addressed.as_deref().map_or(QueuedKeyTarget::Focus, QueuedKeyTarget::Pane))
    }

    /// Keep the key before later navigation, even if its lane is busy.
    pub async fn send(mut self) {
        if self.pending.is_some() {
            let shared = &self.input.shared;
            if shared.ctl.connection() != self.lane.connection || !shared.ctl.is_up() {
                self.discard();
                return;
            }
            let (session, key) = *self.pending.take().unwrap();
            shared.submit_to(self.lane.clone(), &session, vec![Item::Key(key)]);
        } else {
            self.resolve(true, None);
        }
        if let Some(submitted) = self.submitted.take() {
            let _ = submitted.await;
        }
    }

    /// Abandons a key still waiting behind an ordered focus or input request.
    pub fn discard(mut self) {
        self.cancel(self.input.shared.capture(self.lane.connection));
    }

    fn resolve(&mut self, send: bool, capture: Option<u64>) -> Option<u64> {
        let ready = self.ready.take()?;
        let shared = &self.input.shared;
        #[cfg(test)]
        if let Some(run) = tests::BEFORE_DEFERRED_KEY_LOCK.take() {
            run();
        }
        let mut state = shared.state.lock().unwrap();
        // A pump must not consume the cancelled key before we can observe it.
        ready.set(send).ok()?;
        let State { lanes, order, .. } = &mut *state;
        let finished = order.finished;
        let mut discarded = None;
        if let Entry::Occupied(mut lane) = lanes.entry(self.lane.clone()) {
            discarded = capture.filter(|_| {
                lane.get().queue.iter().any(|item| {
                    matches!(item, Item::Key(key) if key.ready.as_ref().is_some_and(|queued| Arc::ptr_eq(queued, &ready)))
                })
            });
            shared.pump(&self.lane, lane.get_mut(), order);
            if lane.get().idle() {
                lane.remove();
            }
        }
        shared.pump_waiting(lanes, order, finished);
        discarded
    }

    fn cancel(&mut self, capture: Option<u64>) {
        let discarded = if let Some(pending) = self.pending.take() {
            let shared = &self.input.shared;
            let mut state = shared.state.lock().unwrap();
            let State { lanes, order, .. } = &mut *state;
            let finished = order.finished;
            order.finish_key(self.lane.connection, &pending.1);
            shared.pump_waiting(lanes, order, finished);
            capture
        } else {
            self.resolve(false, capture)
        };
        self.input.shared.failure(self.lane.connection, discarded, InputFailure::WaitingDiscarded);
    }
}

impl Drop for DeferredFocusKey {
    fn drop(&mut self) {
        self.cancel(None);
    }
}

/// A position in a pane's input lane while its paste text is being read.
/// Dropping the reservation lets later input through without sending a paste.
pub struct PasteReservation {
    input: TerminalInput,
    lane: LaneId,
    slot: Option<Arc<()>>,
    bracketed: bool,
    budget: usize,
    finished: Option<oneshot::Receiver<PasteWrite>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteWrite {
    Acknowledged,
    Failed,
}

impl PasteReservation {
    /// The mode this reservation will use when filled.
    pub fn bracketed(&self) -> bool {
        self.bracketed
    }

    /// A program may change modes while the user decides. Keep the same
    /// position, but cancel if the original pane can't supply a current mode.
    pub fn with_current_mode(mut self, pane: &Pane) -> Option<Self> {
        // A retained screen can still report a mode after its stream stops updating it.
        if pane.error.is_some() {
            return None;
        }
        self.bracketed = pane.current_bracketed_paste()?;
        Some(self)
    }

    /// Reports the result of writing the paste. A paste cancelled before writing closes the channel instead.
    pub fn completion(&mut self) -> oneshot::Receiver<PasteWrite> {
        self.finished.take().expect("paste completion taken once")
    }

    /// Pastes in the reserved position, on the original connection and in
    /// the reserved mode unless refreshed with [`Self::with_current_mode`].
    /// Returns false if there was no text or the lane could not accept it.
    pub fn fill(self, text: &str) -> bool {
        let items = paste_items(text, self.bracketed, self.budget);
        self.fill_items(items)
    }

    /// Fills this position with the same receipt semantics as
    /// [`TerminalInput::write_on_connection`]. Unlike `completion`, this can
    /// count an unanswered write that was dispatched to Rex.
    pub fn fill_with_receipt(self, text: &str) -> Option<oneshot::Receiver<()>> {
        let mut items = paste_items(text, self.bracketed, self.budget);
        let Some(Item::Bytes { receipt, .. }) = items.last_mut() else { return None };
        let (tx, rx) = oneshot::channel();
        *receipt = Some(tx);
        self.fill_items(items).then_some(rx)
    }

    fn fill_items(mut self, items: Vec<Item>) -> bool {
        let slot = self.slot.take().unwrap();
        self.input.shared.resolve_paste(&self.lane, &slot, items)
    }
}

impl Drop for PasteReservation {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            self.input.shared.resolve_paste(&self.lane, slot, Vec::new());
        }
    }
}

fn write_items(bytes: Vec<u8>, budget: usize) -> Vec<Item> {
    let text = String::from_utf8_lossy(&bytes);
    if encoded_len(&text) <= budget {
        vec![Item::bytes(bytes)]
    } else {
        split_text(&text, budget).into_iter().map(|p| Item::bytes(p.into_bytes())).collect()
    }
}

fn paste_items(text: &str, bracketed: bool, budget: usize) -> Vec<Item> {
    pieces(text, bracketed, budget).into_iter().map(|p| Item::bytes(p.into_bytes())).collect()
}

impl Item {
    fn key(payload: Value, pair: KeyPair, code: Option<u32>) -> Self {
        Self::Key(QueuedKey::new(payload, pair, code, None))
    }

    fn bytes(bytes: Vec<u8>) -> Self {
        let len = encoded_len(&String::from_utf8_lossy(&bytes));
        Self::Bytes { bytes, len, paste_end: None, receipt: None }
    }

    fn size(&self) -> usize {
        match self {
            Self::Bytes { bytes, .. } => bytes.len(),
            Self::Key(_) => KEY_SIZE,
            Self::Mouse(report) => RESERVATION_SIZE + report.bytes().len(),
            Self::ReservedPaste { .. } | Self::Fence(_) => RESERVATION_SIZE,
        }
    }

    fn is_waiting_input(&self) -> bool {
        // Fences only order other input. A release can be conditional on a
        // confirmed press, and an unsent mouse release can survive loss.
        !matches!(
            self,
            Self::Fence(_)
                | Self::Mouse(MouseReport::Release(_))
                | Self::Key(QueuedKey { pair: KeyPair::Release(_), .. })
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Write,
    Key,
    Release,
}

impl QueuedKey {
    fn kind(&self) -> Kind {
        if matches!(self.pair, KeyPair::Release(_)) || self.payload["key"]["action"] == "release" {
            Kind::Release
        } else {
            Kind::Key
        }
    }
}

impl TerminalInput {
    /// Answers are awaited on `rt`. `report` hears about input failures.
    pub fn new(ctl: Control, rt: Handle, report: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self::build(ctl, rt, report, None)
    }

    pub fn new_observed(
        ctl: Control,
        rt: Handle,
        report: impl Fn(String) + Send + Sync + 'static,
        observer: impl InputObserver,
    ) -> Self {
        Self::build(ctl, rt, report, Some(Box::new(observer)))
    }

    fn build(
        ctl: Control,
        rt: Handle,
        report: impl Fn(String) + Send + Sync + 'static,
        observer: Option<Box<dyn InputObserver>>,
    ) -> Self {
        let shared = Shared { ctl, rt, report: Box::new(report), observer, state: Mutex::default() };
        Self { shared: Arc::new(shared) }
    }

    /// Discard unsent input when its owner closes. Requests already submitted
    /// to the server can still take effect, but their replies cannot pump a lane.
    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.closed = true;
        state.lanes.clear();
        state.order = InputOrder::default();
    }

    /// Fence unsent keys that relied on server focus. Addressed input keeps its place.
    pub fn invalidate_unaddressed_keys(&self) {
        let connection = self.shared.ctl.connection();
        let mut state = self.shared.state.lock().unwrap();
        let epoch = state.order.focus_epoch;
        state.order.focus_epoch += 1;
        // Report once at invalidation. Pump may reach the discarded keys
        // much later, after an in-flight paste has finished.
        let discarded = state.lanes.iter().any(|(id, lane)| {
            id.connection == connection
                && lane.queue.iter().any(|item| {
                    matches!(item, Item::Key(key) if key.focus_epoch == Some(epoch)
                    && item.is_waiting_input()
                    && !key.ready.as_ref().is_some_and(|ready| ready.get() == Some(&false)))
                })
        });
        drop(state);
        if discarded {
            self.shared.note_failure(connection, InputFailure::WaitingDiscarded);
            (self.shared.report)("Queued input was dropped because the session view changed.".into());
        }
    }

    /// Takes no more input for `blocks` on `connection`, which the server
    /// reports unavailable, and releases the rest. Input waiting for a block
    /// that goes down is discarded rather than kept for its recovery: what
    /// was typed at a pane that could not take it is stale once it can. A
    /// request already sent can still reach the block. `focus` is the server's
    /// focused block on the shown connection and session, so an unaddressed
    /// key routed by server focus is discarded while it names an unavailable
    /// block.
    ///
    /// The discard is quiet. The pane already says it is unavailable, and an
    /// unavailable pane says nothing about the connection's health.
    pub fn set_unavailable(&self, connection: u64, blocks: BTreeSet<String>, focus: Option<(u64, &str, Option<&str>)>) {
        let mut state = self.shared.state.lock().unwrap();
        let State { lanes, order, unavailable, focus: saved_focus, closed, .. } = &mut *state;
        if *closed {
            return;
        }
        let focus = focus.map(|(c, session, block)| (c, session.to_owned(), block.map(str::to_owned)));
        let newly: BTreeSet<String> =
            blocks.iter().filter(|b| unavailable.0 != connection || !unavailable.1.contains(*b)).cloned().collect();
        *unavailable = (connection, blocks);
        *saved_focus = focus;
        let focus_unavailable = saved_focus
            .as_ref()
            .is_some_and(|(c, _, block)| *c == connection && block.as_ref().is_some_and(|b| unavailable.1.contains(b)));
        if newly.is_empty() && !focus_unavailable {
            return;
        }
        let finished = order.finished;
        for (id, lane) in lanes.iter_mut().filter(|(id, _)| id.connection == connection) {
            match &id.target {
                LaneTarget::Block(block) if newly.contains(block) => {
                    lane.discard_queue(connection, order, true, None);
                }
                LaneTarget::Block(_) => {}
                LaneTarget::Focus(session) => {
                    let focused_unavailable = saved_focus.as_ref().is_some_and(|(c, s, block)| {
                        *c == connection && s == session && block.as_ref().is_some_and(|b| unavailable.1.contains(b))
                    });
                    let addressed = |item: &Item| match item {
                        Item::Key(key) => match key.payload["block_id"].as_str() {
                            Some(block) => newly.contains(block),
                            None => focused_unavailable,
                        },
                        _ => false,
                    };
                    if lane.queue.iter().any(addressed) {
                        let (dropped, kept): (VecDeque<Item>, VecDeque<Item>) =
                            std::mem::take(&mut lane.queue).into_iter().partition(addressed);
                        lane.queue = kept;
                        for item in Vec::from(dropped) {
                            lane.queued -= item.size();
                            if let Item::Key(key) = item {
                                order.finish_key(connection, &key);
                            }
                        }
                        self.shared.pump(id, lane, order);
                    }
                }
            }
        }
        lanes.retain(|_, lane| !lane.idle());
        self.shared.pump_waiting(lanes, order, finished);
    }

    /// Records the pane the client now expects server focus to be on, before a
    /// relative focus request is answered or a view arrives. If that pane is
    /// unavailable, queued unaddressed keys are discarded with it.
    pub fn set_focus(&self, connection: u64, session: &str, focus: Option<&str>) {
        let mut state = self.shared.state.lock().unwrap();
        let State { lanes, order, unavailable, focus: saved_focus, closed, .. } = &mut *state;
        if *closed {
            return;
        }
        *saved_focus = Some((connection, session.to_owned(), focus.map(str::to_owned)));
        let focus_unavailable = unavailable.0 == connection && focus.is_some_and(|block| unavailable.1.contains(block));
        if !focus_unavailable {
            return;
        }
        let finished = order.finished;
        for (id, lane) in lanes.iter_mut().filter(|(id, _)| id.connection == connection) {
            let LaneTarget::Focus(lane_session) = &id.target else { continue };
            if lane_session != session {
                continue;
            }
            let addressed = |item: &Item| matches!(item, Item::Key(key) if key.payload["block_id"].is_null());
            if lane.queue.iter().any(addressed) {
                let (dropped, kept): (VecDeque<Item>, VecDeque<Item>) =
                    std::mem::take(&mut lane.queue).into_iter().partition(addressed);
                lane.queue = kept;
                for item in Vec::from(dropped) {
                    lane.queued -= item.size();
                    if let Item::Key(key) = item {
                        order.finish_key(connection, &key);
                    }
                }
                self.shared.pump(id, lane, order);
            }
        }
        lanes.retain(|_, lane| !lane.idle());
        self.shared.pump_waiting(lanes, order, finished);
    }

    /// Reports input that the frontend discarded from its own ordering queue.
    pub fn note_waiting_discarded(&self, connection: u64) {
        self.shared.note_failure(connection, InputFailure::WaitingDiscarded);
    }

    /// Types `bytes` into `block_id`.
    pub fn write(&self, session_id: &str, block_id: &str, bytes: &[u8]) {
        self.submit_write(self.shared.ctl.connection(), session_id, block_id, bytes, None);
    }

    /// Types on the specified connection only. If queued, the receipt resolves
    /// when Rex accepts the last chunk, or when its outcome becomes unknown
    /// after dispatch. A refusal or dropped tail cancels the receipt.
    pub fn write_on_connection(
        &self,
        connection: u64,
        session_id: &str,
        block_id: &str,
        bytes: &[u8],
    ) -> Option<oneshot::Receiver<()>> {
        let (tx, rx) = oneshot::channel();
        self.submit_write(connection, session_id, block_id, bytes, Some(tx)).then_some(rx)
    }

    fn submit_write(
        &self,
        connection: u64,
        session_id: &str,
        block_id: &str,
        bytes: &[u8],
        receipt: Option<oneshot::Sender<()>>,
    ) -> bool {
        if bytes.is_empty() {
            return false;
        }
        if self.shared.ctl.connection() != connection {
            self.shared.note_failure(connection, InputFailure::NotSubmitted);
            return false;
        }
        let Some(budget) = budget(&self.shared.ctl, session_id, block_id) else {
            self.shared.offline(connection);
            return false;
        };
        let mut items = write_items(bytes.to_vec(), budget);
        if let Some(Item::Bytes { receipt: tail, .. }) = items.last_mut() {
            *tail = receipt;
        }
        self.shared.submit(connection, session_id, block_id, items)
    }

    /// Sends a batch of raw writes after earlier pane input. Waits for the lane
    /// so a subsequent focus-routed key cannot pass these bytes on the server.
    pub async fn write_ordered(&self, connection: u64, session: &str, block: &str, batch: Vec<Vec<u8>>) -> bool {
        let Some(budget) =
            budget(&self.shared.ctl, session, block).filter(|_| self.shared.ctl.connection() == connection)
        else {
            self.shared.note_failure(connection, InputFailure::NotSubmitted);
            return false;
        };
        let (done, receipt) = oneshot::channel();
        let mut items: Vec<_> = batch.into_iter().flat_map(|bytes| write_items(bytes, budget)).collect();
        items.push(Item::Fence(done));
        self.shared.submit(connection, session, block, items) && receipt.await.is_ok()
    }

    /// Types `text` into `block_id` as a paste, wrapped in bracketed-paste
    /// markers when the program has asked for them. However many requests
    /// it takes, nothing typed after it lands between them.
    pub fn paste(&self, session_id: &str, block_id: &str, text: &str, bracketed: bool) {
        let connection = self.shared.ctl.connection();
        let Some(budget) = budget(&self.shared.ctl, session_id, block_id) else {
            return self.shared.offline(connection);
        };
        self.shared.submit(connection, session_id, block_id, paste_items(text, bracketed, budget));
    }

    /// Holds a paste's place ahead of later input to `block_id`. Returns
    /// `None` if the input is closed, offline, or the lane has no room.
    pub fn reserve_paste(&self, session_id: &str, block_id: &str, bracketed: bool) -> Option<PasteReservation> {
        let connection = self.shared.ctl.connection();
        self.reserve_paste_on_connection(connection, session_id, block_id, bracketed)
    }

    /// Reserves a paste on the same connection as its pending focus request.
    pub fn reserve_paste_on_connection(
        &self,
        connection: u64,
        session_id: &str,
        block_id: &str,
        bracketed: bool,
    ) -> Option<PasteReservation> {
        let Some(budget) =
            budget(&self.shared.ctl, session_id, block_id).filter(|_| self.shared.ctl.connection() == connection)
        else {
            self.shared.offline(connection);
            return None;
        };
        let slot = Arc::new(());
        let (finished, receipt) = oneshot::channel();
        let item = Item::ReservedPaste { slot: slot.clone(), first: false, finished };
        self.shared.submit(connection, session_id, block_id, vec![item]).then(|| PasteReservation {
            input: self.clone(),
            lane: LaneId::block(connection, block_id),
            slot: Some(slot),
            bracketed,
            budget,
            finished: Some(receipt),
        })
    }

    /// A window can own several block lanes as well as focus-routed keys.
    /// Include reservations and requests awaiting replies: closing the input
    /// now could discard a tail that the next reply would have released.
    pub fn has_pending_input(&self) -> bool {
        self.shared.state.lock().unwrap().lanes.values().any(|lane| !lane.idle())
    }

    /// Changes even if a write settles between two observations of the lanes.
    pub fn submissions(&self) -> u64 {
        self.shared.state.lock().unwrap().submissions
    }

    /// Includes keys that have been submitted but not yet answered.
    pub fn focus_keys_pending(&self, connection: u64, session: &str) -> bool {
        self.shared.state.lock().unwrap().lanes.contains_key(&LaneId::focus(connection, session))
    }

    /// A pane write must not pass focus-routed keys submitted before it.
    pub fn focus_fence(&self, connection: u64, session: &str) -> oneshot::Receiver<()> {
        let (done, receipt) = oneshot::channel();
        let lane = LaneId::focus(connection, session);
        self.shared.submit_to(lane, session, vec![Item::Fence(done)]);
        receipt
    }

    /// Sends `key` by server focus, after any typing `prefix` completes.
    /// `focused` names the block whose earlier input the key must follow.
    pub fn key(&self, session_id: &str, focused: Option<&str>, key: Value, prefix: &[String]) {
        let connection = self.shared.ctl.connection();
        match focused {
            Some(block) => self.focused_key_on_connection(connection, session_id, block, key, prefix),
            None => {
                let state = self.shared.state.lock().unwrap();
                if !state.closed {
                    self.shared.ctl.send("client.key", focus_key_payload(session_id, key, prefix));
                }
            }
        }
    }

    /// Routes by server focus on the connection that showed `focused`.
    pub fn focused_key_on_connection(
        &self,
        connection: u64,
        session_id: &str,
        focused: &str,
        key: Value,
        prefix: &[String],
    ) {
        if self.shared.ctl.is_unidentified_connection(connection) {
            // Without a client ID, Rex may not route keys to this client's focus.
            self.key_to_block_on_connection(connection, session_id, focused, key, prefix);
        } else {
            let payload = focus_key_payload(session_id, key, prefix);
            self.shared.submit(connection, session_id, focused, vec![Item::key(payload, KeyPair::None, None)]);
        }
    }

    /// Routes a key by server focus when no destination pane is known yet.
    /// A deferred key keeps its position even if the physical key is released
    /// before the ordered worker is ready to send the press. A key that could
    /// not send immediately returns a handle to order later focus behind it.
    pub fn key_after_focus(
        &self,
        connection: u64,
        session_id: &str,
        key: Value,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        defer: bool,
    ) -> (Option<DeferredFocusKey>, Option<KeyHold>) {
        self.ordered_key(connection, session_id, focus_key_payload(session_id, key, prefix), physical, defer)
    }

    /// An explicitly addressed key shares the same ordering as focus-routed keys.
    pub fn addressed_key_after_focus(
        &self,
        connection: u64,
        session_id: &str,
        block: &str,
        key: Value,
    ) -> Option<DeferredFocusKey> {
        self.key_to_block_after_focus(connection, session_id, block, key, &[], None).0
    }

    /// Keep the named pane through a deferred press, its repeats and release.
    /// The focus lane leaves the block lane free for an earlier queued paste.
    pub fn key_to_block_after_focus(
        &self,
        connection: u64,
        session_id: &str,
        block: &str,
        key: Value,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) -> (Option<DeferredFocusKey>, Option<KeyHold>) {
        let mut payload = focus_key_payload(session_id, key, prefix);
        payload["block_id"] = json!(block);
        self.ordered_key(connection, session_id, payload, physical, true)
    }

    /// A forwarded binding can run server code. Its caller can wait for the reply,
    /// not just submission, before reading focus. A false receipt means the outcome is unknown.
    pub fn defer_binding_key(
        &self,
        connection: u64,
        session: &str,
        block: &str,
        key: Value,
        prefix: &[String],
    ) -> (DeferredFocusKey, oneshot::Receiver<bool>) {
        let lane = LaneId::block(connection, block);
        let mut payload = focus_key_payload(session, key, prefix);
        let addressed = Some(block.to_owned());
        payload["block_id"] = json!(block);
        let ready = Arc::new(OnceLock::new());
        let (done, reply) = oneshot::channel();
        let mut key = QueuedKey::new(payload, KeyPair::None, None, Some(ready.clone()));
        key.outcome_known = Some(done);
        self.shared.submit_to(lane.clone(), session, vec![Item::Key(key)]);
        (
            DeferredFocusKey {
                input: self.clone(),
                lane,
                addressed,
                ready: Some(ready),
                submitted: None,
                pending: None,
            },
            reply,
        )
    }

    fn ordered_key(
        &self,
        connection: u64,
        session_id: &str,
        payload: Value,
        physical: Option<PhysicalKey>,
        defer: bool,
    ) -> (Option<DeferredFocusKey>, Option<KeyHold>) {
        let lane = LaneId::focus(connection, session_id);
        let (sent, mut submitted) = oneshot::channel();
        let ready = defer.then(|| Arc::new(OnceLock::new()));
        let addressed = payload["block_id"].as_str().map(str::to_owned);
        let hold = self.submit_key(lane.clone(), session_id, payload, physical, ready.clone(), Some(sent));
        let pending = matches!(submitted.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        let pending = pending.then(|| DeferredFocusKey {
            input: self.clone(),
            lane,
            addressed,
            ready,
            submitted: Some(submitted),
            pending: None,
        });
        (pending, hold)
    }

    /// Orders a press or unpaired repeat after pending releases of its key.
    /// Paired repeats and the release use the returned hold. `pin` addresses
    /// the pane even if the server has not yet received the focus request.
    pub fn physical_key(
        &self,
        session_id: &str,
        focused: &str,
        key: Value,
        prefix: &[String],
        physical: PhysicalKey,
        pin: bool,
    ) -> Option<KeyHold> {
        self.physical_key_on_connection(session_id, (self.shared.ctl.connection(), focused), key, prefix, physical, pin)
    }

    /// Keeps a physical press on the connection that showed its pane.
    pub fn physical_key_on_connection(
        &self,
        session_id: &str,
        (connection, focused): (u64, &str),
        key: Value,
        prefix: &[String],
        physical: PhysicalKey,
        pin: bool,
    ) -> Option<KeyHold> {
        let lane = LaneId::block(connection, focused);
        let mut payload = focus_key_payload(session_id, key, prefix);
        if pin || self.shared.ctl.is_unidentified_connection(connection) {
            payload["block_id"] = json!(focused);
        }
        self.submit_key(lane, session_id, payload, Some(physical), None, None)
    }

    /// Pins the press, repeats and release to the pane on the validated connection.
    pub fn hold_key_on_connection(
        &self,
        connection: u64,
        session_id: &str,
        block: &str,
        key: Value,
        code: u32,
    ) -> Option<KeyHold> {
        let lane = LaneId::block(connection, block);
        let mut payload = focus_key_payload(session_id, key, &[]);
        payload["block_id"] = json!(block);
        self.submit_key(lane, session_id, payload, Some(PhysicalKey { code, pair_release: true }), None, None)
    }

    fn submit_key(
        &self,
        lane: LaneId,
        session: &str,
        payload: Value,
        physical: Option<PhysicalKey>,
        ready: Option<Arc<OnceLock<bool>>>,
        submitted: Option<oneshot::Sender<()>>,
    ) -> Option<KeyHold> {
        let press = physical.filter(|physical| physical.pair_release).map(|p| {
            let block = payload["block_id"].as_str().map(str::to_owned);
            (p.code, Arc::new(PressState { focus_epoch: OnceLock::new(), reached_terminal: OnceLock::new(), block }))
        });
        let pair = press.as_ref().map_or(KeyPair::None, |(_, press)| KeyPair::Press(PendingPress(press.clone())));
        let mut key = QueuedKey::new(payload, pair, physical.map(|p| p.code), ready.clone());
        key.submitted = submitted;
        self.shared.submit_to(lane.clone(), session, vec![Item::Key(key)]);
        press.map(|(code, press)| KeyHold {
            input: self.clone(),
            lane,
            session: session.to_owned(),
            code,
            press,
            ready,
        })
    }

    /// Like `key`, but a later focus change must not retarget the key.
    pub fn key_to_block(&self, session_id: &str, block_id: &str, key: Value) {
        self.key_to_block_with_prefix(session_id, block_id, key, &[]);
    }

    pub fn key_to_block_with_prefix(&self, session_id: &str, block_id: &str, key: Value, prefix: &[String]) {
        self.key_to_block_on_connection(self.shared.ctl.connection(), session_id, block_id, key, prefix);
    }

    /// Retains the generation on which the caller validated its pane target.
    pub fn key_to_block_on_connection(
        &self,
        connection: u64,
        session_id: &str,
        block_id: &str,
        key: Value,
        prefix: &[String],
    ) {
        let mut payload = focus_key_payload(session_id, key, prefix);
        payload["block_id"] = json!(block_id);
        let item = Item::key(payload, KeyPair::None, None);
        self.shared.submit(connection, session_id, block_id, vec![item]);
    }
}

fn focus_key_payload(session_id: &str, key: Value, prefix: &[String]) -> Value {
    let mut payload = json!({"session_id": session_id, "key": key});
    if !prefix.is_empty() {
        payload["prefix"] = json!(prefix);
    }
    payload
}

impl Shared {
    fn capture(&self, connection: u64) -> Option<u64> {
        self.observer.as_ref()?.capture(connection)
    }

    fn failure(&self, connection: u64, capture: Option<u64>, failure: InputFailure) {
        if let Some((observer, capture)) = self.observer.as_ref().zip(capture) {
            observer.failure(connection, capture, failure);
        }
    }

    fn note_failure(&self, connection: u64, failure: InputFailure) {
        self.failure(connection, self.capture(connection), failure);
    }

    fn submit(self: &Arc<Self>, connection: u64, session_id: &str, block_id: &str, items: Vec<Item>) -> bool {
        self.submit_to(LaneId::block(connection, block_id), session_id, items)
    }

    fn submit_to(self: &Arc<Self>, id: LaneId, session_id: &str, items: Vec<Item>) -> bool {
        self.submit_items(id, session_id, items, false)
    }

    fn is_live(&self, connection: u64) -> bool {
        self.ctl.is_up() && self.ctl.connection() == connection
    }

    fn submit_items(self: &Arc<Self>, id: LaneId, session_id: &str, items: Vec<Item>, require_idle: bool) -> bool {
        if items.is_empty() {
            return false;
        }
        let size = items.iter().map(Item::size).sum::<usize>();
        let (report, capture) = {
            let mut state = self.state.lock().unwrap();
            let State { lanes, order, told, closed, submissions, unavailable, focus } = &mut *state;
            if *closed || (require_idle && lanes.get(&id).is_some_and(|lane| !lane.idle())) {
                return false;
            }
            let blocked = unavailable.0 == id.connection
                && match &id.target {
                    LaneTarget::Block(block) => unavailable.1.contains(block),
                    LaneTarget::Focus(session) => {
                        let focused_unavailable = focus.as_ref().is_some_and(|(c, s, block)| {
                            *c == id.connection
                                && s == session
                                && block.as_ref().is_some_and(|b| unavailable.1.contains(b))
                        });
                        items.iter().any(|item| match item {
                            Item::Key(key) => key.payload["block_id"]
                                .as_str()
                                .map_or(focused_unavailable, |block| unavailable.1.contains(block)),
                            _ => false,
                        })
                    }
                };
            if blocked {
                let finished = order.finished;
                for item in items {
                    match item {
                        Item::Key(key) => order.finish_key(id.connection, &key),
                        Item::Mouse(MouseReport::Press { press, .. }) => finish_mouse_press(press, false, order),
                        Item::Bytes { paste_end: Some(paste_end), .. } => {
                            let _ = paste_end.send(PasteWrite::Failed);
                        }
                        _ => {}
                    }
                }
                self.pump_waiting(lanes, order, finished);
                return false;
            }
            // A key behind a paste or focus change might not reach pump until after reconnect.
            if let [Item::Key(key)] = items.as_slice()
                && !self.is_live(id.connection)
            {
                let finished = order.finished;
                order.finish_key(id.connection, key);
                self.pump_waiting(lanes, order, finished);
                drop(state);
                if key.kind() == Kind::Key {
                    self.note_failure(id.connection, InputFailure::NotSubmitted);
                    (self.report)(KEY_NOT_SENT.into());
                }
                return false;
            }
            let entry = lanes.entry(id.clone());
            let mut entry = match entry {
                Entry::Occupied(entry) => entry,
                Entry::Vacant(entry) => entry.insert_entry(Lane {
                    session: session_id.to_owned(),
                    busy: Busy::Idle,
                    queue: VecDeque::new(),
                    queued: 0,
                    waiting_for_order: false,
                }),
            };
            let lane = entry.get_mut();
            if !lane.can_queue(size) {
                let capture = self.capture(id.connection).filter(|_| items.iter().any(Item::is_waiting_input));
                let finished = order.finished;
                for item in items {
                    if let Item::Key(key) = item {
                        order.finish_key(id.connection, &key);
                    }
                }
                self.pump_waiting(lanes, order, finished);
                (tell(told, QUEUE_FULL.into()), capture)
            } else {
                let finished = order.finished;
                *submissions += 1;
                lane.queued += size;
                lane.queue.reserve(items.len());
                for mut item in items {
                    match &mut item {
                        Item::Key(key) => order.enqueue(id.connection, key),
                        Item::ReservedPaste { first, .. } => {
                            // The first paste keeps its allowance even if more input queues behind it.
                            *first = lane.queue.is_empty();
                        }
                        _ => {}
                    }
                    lane.queue.push_back(item);
                }
                self.pump(&id, lane, order);
                if lane.idle() {
                    entry.remove();
                }
                self.pump_waiting(lanes, order, finished);
                return true;
            }
        };
        self.failure(id.connection, capture, InputFailure::NotSubmitted);
        if let Some(msg) = report {
            (self.report)(msg);
        }
        false
    }

    fn resolve_paste(self: &Arc<Self>, id: &LaneId, slot: &Arc<()>, mut items: Vec<Item>) -> bool {
        let mut accepted = false;
        let (report, rejected, discarded) = {
            let mut state = self.state.lock().unwrap();
            let State { lanes, order, told, .. } = &mut *state;
            let Some(lane) = lanes.get_mut(id) else { return false };
            let is_slot =
                |item: &Item| matches!(item, Item::ReservedPaste { slot: queued, .. } if Arc::ptr_eq(slot, queued));
            let Some(index) = lane.queue.iter().position(is_slot) else { return false };
            let finished = order.finished;
            let Some(Item::ReservedPaste { first, finished: paste_done, .. }) = lane.queue.remove(index) else {
                unreachable!()
            };
            lane.queued -= RESERVATION_SIZE;
            let mut rejected = None;
            let mut discarded = None;
            let report = if !self.is_live(id.connection) {
                let lost = !lane.queue.is_empty() || !items.is_empty();
                let capture = self.capture(id.connection);
                rejected = capture.filter(|_| !items.is_empty());
                discarded = lane.discard_queue(id.connection, order, false, capture);
                if lost { tell(told, CONNECTION_LOST.into()) } else { None }
            } else {
                let size = items.iter().map(Item::size).sum::<usize>();
                let report = if items.is_empty() {
                    None
                } else if !first && lane.queued + size > MOST_QUEUED {
                    rejected = self.capture(id.connection);
                    tell(told, QUEUE_FULL.into())
                } else {
                    let Some(Item::Bytes { paste_end, .. }) = items.last_mut() else { unreachable!() };
                    *paste_end = Some(paste_done);
                    let count = items.len();
                    lane.queued += size;
                    lane.queue.extend(items);
                    // Move the pieces into the slot without inserting each one separately.
                    lane.queue.make_contiguous()[index..].rotate_right(count);
                    accepted = true;
                    None
                };
                self.pump(id, lane, order);
                report
            };
            if lane.idle() {
                lanes.remove(id);
            }
            self.pump_waiting(lanes, order, finished);
            (report, rejected, discarded)
        };
        self.failure(id.connection, rejected, InputFailure::NotSubmitted);
        self.failure(id.connection, discarded, InputFailure::WaitingDiscarded);
        if let Some(msg) = report {
            (self.report)(msg);
        }
        accepted
    }

    fn offline(&self, connection: u64) {
        let (report, capture) = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            (tell(&mut state.told, "terminal input was dropped: not connected".into()), self.capture(connection))
        };
        self.failure(connection, capture, InputFailure::NotSubmitted);
        if let Some(msg) = report {
            (self.report)(msg);
        }
    }

    /// Sends what the lane's state allows, front first.
    fn pump(self: &Arc<Self>, id: &LaneId, lane: &mut Lane, order: &mut InputOrder) {
        let connection = id.connection;
        lane.waiting_for_order = false;
        loop {
            match lane.queue.front() {
                Some(Item::Key(key)) if !matches!(lane.busy, Busy::Write { .. }) => {
                    // Ordered keys also pass here when the worker releases them. A key
                    // can still be waiting on a physical release at that point.
                    let stale = key.focus_epoch.is_some_and(|epoch| epoch != order.focus_epoch);
                    // A confirmed key-down still needs its key-up, even if focus
                    // changed while the press was in flight. Never guess a pane.
                    let release_block = match (&key.pair, &id.target) {
                        (KeyPair::Release(_), LaneTarget::Block(block)) if stale => Some(block),
                        _ => None,
                    };
                    let ready = if stale && release_block.is_none() {
                        Some(false)
                    } else {
                        key.ready.as_ref().map_or(Some(true), |r| r.get().copied())
                    };
                    match ready {
                        None => return,
                        Some(false) => {
                            let Some(Item::Key(key)) = lane.queue.pop_front() else { unreachable!() };
                            order.finish_key(connection, &key);
                            lane.queued -= KEY_SIZE;
                            continue;
                        }
                        Some(true) => {}
                    }
                    if order.waits(connection, key) {
                        lane.waiting_for_order = true;
                        return;
                    }
                    if matches!(&key.pair, KeyPair::Release(press) if press.reached_terminal.get().is_none()) {
                        return;
                    }
                    let Some(Item::Key(mut key)) = lane.queue.pop_front() else { unreachable!() };
                    if let Some(block) = release_block {
                        key.payload["block_id"] = json!(block);
                    }
                    lane.queued -= KEY_SIZE;
                    order.finish_key(connection, &key);
                    let kind = key.kind();
                    let press = match key.pair {
                        KeyPair::Release(press) if press.reached_terminal.get() == Some(&false) => continue,
                        KeyPair::Press(press) => Some(press),
                        _ => None,
                    };
                    lane.busy = Busy::Keys(if let Busy::Keys(n) = lane.busy { n + 1 } else { 1 });
                    self.start(id, kind, key.payload, press, Vec::new(), key.outcome_known);
                    if let Some(sent) = key.submitted {
                        let _ = sent.send(());
                    }
                }
                Some(Item::Fence(_)) if matches!(lane.busy, Busy::Idle) => {
                    let Some(Item::Fence(done)) = lane.queue.pop_front() else { unreachable!() };
                    lane.queued -= RESERVATION_SIZE;
                    let _ = done.send(());
                }
                Some(Item::Mouse(report)) if matches!(lane.busy, Busy::Idle) => {
                    let live = self.is_live(connection);
                    if live && report.waiting() {
                        lane.waiting_for_order = true;
                        return;
                    }
                    let item = lane.queue.pop_front().unwrap();
                    lane.queued -= item.size();
                    let Item::Mouse(report) = item else { unreachable!() };
                    if !live {
                        if let MouseReport::Press { press, .. } = report {
                            finish_mouse_press(press, false, order);
                        }
                        continue;
                    }
                    match &report {
                        MouseReport::Press { press, .. } if !press.cancelled() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: Some(press.clone()) };
                        }
                        MouseReport::Press { press, .. } => {
                            finish_mouse_press(press.clone(), false, order);
                            continue;
                        }
                        MouseReport::Motion { press, .. } if press.confirmed() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: None };
                        }
                        MouseReport::Release(release) if release.take() => {
                            lane.busy = Busy::Write { paste_end: None, mouse_press: None };
                        }
                        _ => continue,
                    }
                    self.start_write(id, &lane.session, report.bytes(), Vec::new());
                    return;
                }
                Some(Item::Bytes { .. }) if matches!(lane.busy, Busy::Idle) => {
                    let LaneTarget::Block(block_id) = &id.target else { unreachable!() };
                    // Disconnected, the request fails whatever its size.
                    let budget = budget(&self.ctl, &lane.session, block_id).unwrap_or(0);
                    let (mut data, mut used, mut receipts) = (Vec::new(), 0, Vec::new());
                    let mut paste_end = None;
                    while let Some(&Item::Bytes { len, .. }) = lane.queue.front() {
                        if !data.is_empty() && used + len > budget {
                            break;
                        }
                        let Some(Item::Bytes { bytes, paste_end: ends, receipt, .. }) = lane.queue.pop_front() else {
                            unreachable!()
                        };
                        used += len;
                        lane.queued -= bytes.len();
                        data.extend(bytes);
                        receipts.extend(receipt);
                        if ends.is_some() {
                            paste_end = ends;
                            break;
                        }
                    }
                    lane.busy = Busy::Write { paste_end, mouse_press: None };
                    self.start_write(id, &lane.session, &data, receipts);
                    return;
                }
                _ => return,
            }
        }
    }

    fn pump_waiting(self: &Arc<Self>, lanes: &mut HashMap<LaneId, Lane>, order: &mut InputOrder, mut finished: u64) {
        // A woken lane can settle a report or send a key and unblock another lane.
        while finished != order.finished {
            finished = order.finished;
            lanes.retain(|id, lane| {
                if lane.waiting_for_order {
                    self.pump(id, lane, order);
                }
                !lane.idle()
            });
        }
    }

    fn start_write(self: &Arc<Self>, id: &LaneId, session_id: &str, bytes: &[u8], receipts: Vec<oneshot::Sender<()>>) {
        let LaneTarget::Block(block_id) = &id.target else { unreachable!() };
        let args = json!({"data": String::from_utf8_lossy(bytes)});
        let payload = json!({"session_id": session_id, "block_id": block_id, "method": "write", "args": args});
        self.start(id, Kind::Write, payload, None, receipts, None);
    }

    fn start(
        self: &Arc<Self>,
        id: &LaneId,
        kind: Kind,
        payload: Value,
        press: Option<PendingPress>,
        receipts: Vec<oneshot::Sender<()>>,
        outcome_known: Option<oneshot::Sender<bool>>,
    ) {
        let method = match kind {
            Kind::Write => "block.method",
            Kind::Key | Kind::Release => "client.key",
        };
        let (sent, mut dispatched) = if receipts.is_empty() {
            (None, None)
        } else {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        };
        let capture = self.capture(id.connection);
        let answer = self.ctl.request_on_connection_with_dispatch(id.connection, method, payload, sent);
        let shared = self.clone();
        let id = id.clone();
        self.rt.spawn(async move {
            let result = answer.await;
            // A socket write isn't enough if Rex explicitly refused the input.
            if result.is_ok()
                || (result.as_ref().is_err_and(is_outcome_unknown)
                    && dispatched.as_mut().is_some_and(|rx| rx.try_recv().is_ok()))
            {
                for receipt in receipts {
                    let _ = receipt.send(());
                }
            }
            if let Some(known) = outcome_known {
                let _ = known.send(!result.as_ref().is_err_and(is_outcome_unknown));
            }
            shared.answered(&id, kind, result, press, capture);
        });
    }

    fn answered(
        self: &Arc<Self>,
        id: &LaneId,
        kind: Kind,
        result: Result<Value>,
        press: Option<PendingPress>,
        capture: Option<u64>,
    ) {
        let failure = capture.and_then(|_| result.as_ref().err().map(InputFailure::classify));
        let key_notice = if kind == Kind::Key {
            result.as_ref().err().and_then(rpc_error_code).map(|code| match code {
                "not_found" if matches!(id.target, LaneTarget::Block(_)) => KEY_PANE_GONE,
                "timeout" => "The shortcut took too long. Check its script.",
                "internal" => "The shortcut failed. Check its script.",
                _ => "Rex rejected the key. Check the pane and try again.",
            })
        } else {
            None
        };
        let (report, discarded) = {
            let mut state = self.state.lock().unwrap();
            if let Some(press) = press {
                let reaches_terminal = result.as_ref().is_ok_and(|value| value["handled"].as_bool() != Some(true));
                let _ = press.0.reached_terminal.set(reaches_terminal);
            }
            let State { lanes, order, told, .. } = &mut *state;
            let finished = order.finished;
            let Some(lane) = lanes.get_mut(id) else { return };
            let paste_end = match std::mem::replace(&mut lane.busy, Busy::Idle) {
                Busy::Write { paste_end, mouse_press } => {
                    if let Some(ack) = mouse_press {
                        finish_mouse_press(ack, result.is_ok(), order);
                    }
                    paste_end
                }
                Busy::Keys(n) if n > 1 => {
                    lane.busy = Busy::Keys(n - 1);
                    None
                }
                _ => None,
            };
            let refused_key = kind == Kind::Key && result.as_ref().is_err_and(is_not_submitted);
            let uncertain_key = kind == Kind::Key && result.as_ref().is_err_and(is_outcome_unknown);
            let failed = match result {
                Ok(_) => {
                    *told = false;
                    None
                }
                // A settled refusal doesn't break ordering. Report it without
                // discarding the inputs that follow or replaying the key.
                Err(e) if kind != Kind::Write && rpc_error_code(&e).is_some() => None,
                Err(_) if refused_key => Some(KEY_NOT_SENT.into()),
                Err(_) if uncertain_key => Some(KEY_UNCONFIRMED.into()),
                // A failed key-up doesn't mean the terminal missed the press.
                Err(e) if kind == Kind::Release && is_not_submitted(&e) => Some("Key release not sent.".into()),
                Err(e) if kind == Kind::Release && is_outcome_unknown(&e) => {
                    Some("Couldn't confirm the key was released.".into())
                }
                Err(e) if is_unanswered(&e) => {
                    Some(format!("terminal input was dropped: {e:#}; the last of it may still arrive"))
                }
                Err(e) => Some(format!("terminal input was dropped: {e:#}")),
            }
            .or_else(|| (!lane.queue.is_empty() && !self.is_live(id.connection)).then(|| CONNECTION_LOST.to_owned()));
            let outcome = if failed.is_some() { PasteWrite::Failed } else { PasteWrite::Acknowledged };
            let (report, discarded) = match failed {
                Some(msg) => {
                    let capture = self.capture(id.connection);
                    let discarded = lane.discard_queue(id.connection, order, self.is_live(id.connection), capture);
                    // A new press can replace an earlier notice even if nothing was acknowledged.
                    let notice = if refused_key || uncertain_key {
                        *told |= uncertain_key;
                        Some(msg)
                    } else {
                        tell(told, msg)
                    };
                    (notice, discarded)
                }
                None => {
                    self.pump(id, lane, order);
                    (None, None)
                }
            };
            if let Some(paste_end) = paste_end {
                let _ = paste_end.send(outcome);
            }
            if lane.idle() {
                lanes.remove(id);
            }
            self.pump_waiting(lanes, order, finished);
            (report, discarded)
        };
        if let Some(failure) = failure {
            self.failure(id.connection, capture, failure);
        } else if let Some((observer, capture)) = self.observer.as_ref().zip(capture) {
            observer.recovered(id.connection, capture);
        }
        self.failure(id.connection, discarded, InputFailure::WaitingDiscarded);
        if let Some(msg) = report.or_else(|| key_notice.filter(|_| self.is_live(id.connection)).map(str::to_owned)) {
            (self.report)(msg);
        }
    }
}

impl Lane {
    fn can_queue(&self, size: usize) -> bool {
        self.queue.is_empty() || self.queued + size <= MOST_QUEUED
    }

    fn discard_queue(
        &mut self,
        connection: u64,
        order: &mut InputOrder,
        live: bool,
        capture: Option<u64>,
    ) -> Option<u64> {
        let mut discarded = None;
        for item in self.queue.drain(..) {
            if capture.is_some() && item.is_waiting_input() {
                discarded = capture;
            }
            match item {
                Item::Key(key) => order.finish_key(connection, &key),
                Item::Mouse(MouseReport::Press { press, .. }) => finish_mouse_press(press, false, order),
                // Only connection loss can leave an unsent release eligible for recovery.
                Item::Mouse(MouseReport::Release(release)) if live => release.cancel(),
                // An earlier chunk failed while the completion was still queued with the last chunk.
                Item::Bytes { paste_end: Some(paste_end), .. } => {
                    let _ = paste_end.send(PasteWrite::Failed);
                }
                _ => {}
            }
        }
        self.queued = 0;
        self.waiting_for_order = false;
        discarded
    }

    fn idle(&self) -> bool {
        matches!(self.busy, Busy::Idle) && self.queue.is_empty()
    }
}

fn finish_mouse_press(press: Arc<MousePress>, delivered: bool, order: &mut InputOrder) {
    let _ = press.ack.set(delivered);
    order.finished += 1;
}

fn tell(told: &mut bool, msg: String) -> Option<String> {
    (!std::mem::replace(told, true)).then_some(msg)
}

#[cfg(test)]
mod tests {
    mod property;

    use std::{cell::RefCell, thread, time::Duration};

    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::{mpsc, oneshot};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::control::{
        Event,
        tests::{PeerWs, answer, next_request, select_protocol, serve_one, until_closed, welcome},
    };

    thread_local! {
        pub(super) static BEFORE_DEFERRED_KEY_LOCK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    fn input(ctl: &Control) -> (TerminalInput, mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let input = TerminalInput::new(ctl.clone(), Handle::current(), move |msg| {
            let _ = tx.send(msg);
        });
        (input, rx)
    }

    #[derive(Clone, Default)]
    struct Failures(Arc<Mutex<Vec<InputFailure>>>);

    impl InputObserver for Failures {
        fn capture(&self, _connection: u64) -> Option<u64> {
            Some(17)
        }

        fn failure(&self, _connection: u64, capture: u64, failure: InputFailure) {
            assert_eq!(capture, 17);
            self.0.lock().unwrap().push(failure);
        }
    }

    impl Failures {
        fn check(&self, expected: &[InputFailure]) {
            assert_eq!(self.0.lock().unwrap().as_slice(), expected);
        }
    }

    fn input_with_failures(
        ctl: &Control,
        observed: bool,
    ) -> (TerminalInput, mpsc::UnboundedReceiver<String>, Failures) {
        let failures = Failures::default();
        let (input, reports) = if observed {
            let (tx, rx) = mpsc::unbounded_channel();
            let input = TerminalInput::new_observed(
                ctl.clone(),
                Handle::current(),
                move |msg| {
                    let _ = tx.send(msg);
                },
                failures.clone(),
            );
            (input, rx)
        } else {
            input(ctl)
        };
        (input, reports, failures)
    }

    fn data(request: &Value) -> &str {
        request["payload"]["args"]["data"].as_str().unwrap()
    }

    /// Fails if a request arrives within a tenth of a second.
    async fn nothing_more(ws: &mut PeerWs) {
        let early = tokio::time::timeout(Duration::from_millis(100), next_request(ws)).await;
        assert!(early.is_err(), "sent too soon: {}", early.unwrap());
    }

    /// Waits until every lane has had its answers.
    async fn settled(input: &TerminalInput) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !input.shared.state.lock().unwrap().lanes.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("input never settled");
    }

    fn typed(c: char) -> Value {
        crate::keys::RexKey::typed(c).to_json()
    }

    #[tokio::test]
    async fn input_for_an_unavailable_block_is_discarded_and_not_sent_on_its_recovery() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let first = next_request(&mut ws).await;
            assert_eq!((first["payload"]["block_id"].as_str(), data(&first)), (Some("b"), "a"));
            let beside = next_request(&mut ws).await;
            assert_eq!((beside["payload"]["block_id"].as_str(), data(&beside)), (Some("other"), "o"));
            nothing_more(&mut ws).await;
            answer(&mut ws, &first, json!({})).await;
            answer(&mut ws, &beside, json!({})).await;
            let after = next_request(&mut ws).await;
            assert_eq!((after["payload"]["block_id"].as_str(), data(&after)), (Some("b"), "z"));
            answer(&mut ws, &after, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, failures) = {
            let (input, reports, failures) = input_with_failures(&ctl, true);
            drop(reports);
            (input, failures)
        };
        let connection = ctl.connection();
        input.write("s", "b", b"a");
        let mut waiting = input.write_on_connection(connection, "s", "b", b"x").unwrap();
        let paste = input.reserve_paste("s", "b", false).unwrap();
        input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), None);
        assert!(matches!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Closed)), "queued input is dropped");
        input.write("s", "b", b"y");
        input.key_to_block("s", "b", typed('k'));
        assert!(input.addressed_key_after_focus(connection, "s", "b", typed('m')).is_none());
        assert!(input.reserve_paste("s", "b", false).is_none());
        input.write("s", "other", b"o");
        settled(&input).await;
        input.set_unavailable(connection, BTreeSet::new(), None);
        assert!(!paste.fill("stale"));
        input.write("s", "b", b"z");
        settled(&input).await;
        failures.check(&[]);
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn unaddressed_keys_to_an_unavailable_focused_block_are_discarded() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            assert!(key["payload"]["block_id"].is_null());
            assert_eq!(key["payload"]["key"]["text"].as_str(), Some("o"));
            answer(&mut ws, &key, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        let connection = ctl.connection();
        input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), Some((connection, "s", Some("b"))));
        let _ = input.key_after_focus(connection, "s", typed('x'), &[], None, false);
        // Moving server focus to an available block lets unaddressed keys through.
        input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), Some((connection, "s", Some("o"))));
        let _ = input.key_after_focus(connection, "s", typed('o'), &[], None, false);
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn an_unavailable_block_on_another_connection_does_not_stop_input() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let first = next_request(&mut ws).await;
            assert_eq!(data(&first), "a");
            answer(&mut ws, &first, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        input.set_unavailable(ctl.connection() + 1, BTreeSet::from(["b".to_owned()]), None);
        input.write("s", "b", b"a");
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn bytes_typed_while_a_write_is_out_wait_for_its_answer_and_go_together() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let first = next_request(&mut ws).await;
            assert_eq!(data(&first), "a");
            assert_eq!(next_request(&mut ws).await["method"], "session.view", "the first write waited");
            nothing_more(&mut ws).await;
            answer(&mut ws, &first, json!({})).await;
            let second = next_request(&mut ws).await;
            assert_eq!(data(&second), "bcd");
            answer(&mut ws, &second, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);

        input.write("s", "b", b"a");
        ctl.send("session.view", json!({}));
        let mut receipts =
            [b"b", b"c", b"d"].map(|b| input.write_on_connection(ctl.connection(), "s", "b", b).unwrap());
        for receipt in &mut receipts {
            assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        }
        settled(&input).await;
        for receipt in &mut receipts {
            assert_eq!(receipt.try_recv(), Ok(()));
        }
        assert!(reports.try_recv().is_err());
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_split_write_has_no_receipt_if_its_last_chunk_is_dropped() {
        let (refuse, ready) = oneshot::channel();
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let first = next_request(&mut ws).await;
            assert!(data(&first).ends_with('x'));
            ready.await.unwrap();
            refuse_key(&mut ws, &first).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        let budget = budget(&ctl, "s", "b").unwrap();
        let mut bytes = vec![b'x'; budget];
        bytes.push(b'y');
        let mut receipt = input.write_on_connection(ctl.connection(), "s", "b", &bytes).unwrap();
        assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        refuse.send(()).unwrap();
        settled(&input).await;
        assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        assert!(reports.try_recv().unwrap().contains("not found"));
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn each_block_keeps_its_order_when_answers_come_late_and_out_of_order() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let a1 = next_request(&mut ws).await;
            let x = next_request(&mut ws).await;
            assert_eq!((data(&a1), data(&x)), ("1", "x"), "block b waited for block a");
            nothing_more(&mut ws).await;
            answer(&mut ws, &x, json!({})).await;
            let y = next_request(&mut ws).await;
            assert_eq!(data(&y), "y");
            answer(&mut ws, &y, json!({})).await;
            nothing_more(&mut ws).await;
            answer(&mut ws, &a1, json!({})).await;
            let a2 = next_request(&mut ws).await;
            assert_eq!(data(&a2), "23");
            answer(&mut ws, &a2, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);

        for (block, b) in [("a", "1"), ("b", "x"), ("a", "2"), ("b", "y"), ("a", "3")] {
            input.write("s", block, b.as_bytes());
        }
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_key_follows_the_write_before_it_and_a_write_follows_the_keys_before_it() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let paste = next_request(&mut ws).await;
            assert_eq!(data(&paste), "paste");
            let elsewhere = next_request(&mut ws).await;
            assert_eq!(elsewhere["payload"]["key"]["text"], "k", "a key for another block waited");
            nothing_more(&mut ws).await;
            answer(&mut ws, &paste, json!({})).await;
            let x = next_request(&mut ws).await;
            let y = next_request(&mut ws).await;
            assert_eq!((&x["method"], &y["method"]), (&json!("client.key"), &json!("client.key")));
            assert_eq!((&x["payload"]["key"]["text"], &y["payload"]["key"]["text"]), (&json!("x"), &json!("y")));
            assert!(x["payload"].get("block_id").is_none());
            assert_eq!(y["payload"]["block_id"], "b");
            nothing_more(&mut ws).await;
            answer(&mut ws, &y, json!({})).await;
            nothing_more(&mut ws).await;
            answer(&mut ws, &x, json!({})).await;
            let z = next_request(&mut ws).await;
            assert_eq!(data(&z), "z");
            answer(&mut ws, &z, json!({})).await;
            answer(&mut ws, &elsewhere, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);

        input.write("s", "b", b"paste");
        input.key("s", Some("b"), typed('x'), &[]);
        input.key_to_block("s", "b", typed('y'));
        input.write("s", "b", b"z");
        input.key("s", Some("other"), typed('k'), &[]);
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn an_unanswered_write_drops_what_waits_behind_it_and_reports_once() {
        for observed in [false, true] {
            unanswered_write(observed).await;
        }
    }

    async fn unanswered_write(observed: bool) {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            assert_eq!(data(&next_request(&mut ws).await), "a");
            // Neither is answered, and "b" and "c" are never sent.
            assert_eq!(data(&next_request(&mut ws).await), "d");
            let e = next_request(&mut ws).await;
            assert_eq!(data(&e), "e");
            answer(&mut ws, &e, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = Duration::from_millis(100);
        let (input, mut reports, failures) = input_with_failures(&ctl, observed);

        let connection = ctl.connection();
        let mut first = input.write_on_connection(connection, "s", "b", b"a").unwrap();
        let lost = input.reserve_paste("s", "b", true).unwrap();
        let mut receipts = [b"b", b"c"].map(|b| input.write_on_connection(connection, "s", "b", b).unwrap());
        let told = tokio::time::timeout(Duration::from_secs(2), reports.recv()).await.unwrap().unwrap();
        assert!(told.contains("didn't answer") && told.contains("may still arrive"), "{told}");
        settled(&input).await;
        assert_eq!(first.try_recv(), Ok(()), "a was dispatched and might still arrive");
        for receipt in &mut receipts {
            assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        }
        let fresh = input.reserve_paste("s", "b", false).unwrap();
        lost.fill("don't revive discarded input");
        fresh.fill("d");
        settled(&input).await;
        assert!(reports.try_recv().is_err(), "the same trouble was reported twice");
        input.write("s", "b", b"e");
        settled(&input).await;
        failures.check(if observed {
            &[InputFailure::Deadline, InputFailure::WaitingDiscarded, InputFailure::Deadline]
        } else {
            &[]
        });
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_reconnect_never_replays_a_refused_or_unanswered_key() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let accept = || async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                let rev = crate::control::API_REVISION;
                ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
                ws
            };
            let (control, mut first) = tokio::join!(Control::connect(&endpoint), accept());
            let (mut ctl, mut events) = control.unwrap();
            ctl.answer_within = Duration::from_millis(100);
            let (input, mut reports, failures) = input_with_failures(&ctl, true);
            let old = ctl.connection();
            input.focused_key_on_connection(old, "s", "b", typed('x'), &[]);
            assert_eq!(next_request(&mut first).await["payload"]["key"], typed('x'));
            assert_eq!(reports.recv().await.as_deref(), Some(KEY_UNCONFIRMED));
            drop(first);
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            input.focused_key_on_connection(old, "s", "b", typed('y'), &[]);
            assert_eq!(reports.recv().await.as_deref(), Some(KEY_NOT_SENT));

            let mut next = accept().await;
            let Some(Event::Back { connection, .. }) = events.recv().await else { panic!("did not reconnect") };
            input.focused_key_on_connection(old, "s", "b", typed('z'), &[]);
            assert_eq!(reports.recv().await.as_deref(), Some(KEY_NOT_SENT));
            input.focused_key_on_connection(connection, "s", "b", typed('n'), &[]);
            let fresh = next_request(&mut next).await;
            assert_eq!(fresh["payload"]["key"], typed('n'));
            answer(&mut next, &fresh, json!({})).await;
            nothing_more(&mut next).await;
            failures.check(&[InputFailure::Deadline, InputFailure::NotSubmitted, InputFailure::NotSubmitted]);
            ctl.close();
            until_closed(next).await;
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn each_unanswered_press_warns_without_resending() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            for c in ['x', 'y'] {
                assert_eq!(next_request(&mut ws).await["payload"]["key"], typed(c));
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)), "unexpected extra key");
        })
        .await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = Duration::from_millis(40);
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        for c in ['x', 'y'] {
            input.key_to_block("s", "b", typed(c));
            settled(&input).await;
            assert_eq!(reports.try_recv().ok().as_deref(), Some(KEY_UNCONFIRMED));
        }
        failures.check(&[InputFailure::Deadline; 2]);
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn an_unsent_or_unanswered_release_does_not_describe_the_accepted_press() {
        for unsent in [true, false] {
            let (endpoint, peer) = serve_one(move |mut ws| async move {
                let press = next_request(&mut ws).await;
                assert_eq!(press["payload"]["key"], typed('x'));
                answer(&mut ws, &press, json!({"handled":false})).await;
                if !unsent {
                    let release = next_request(&mut ws).await;
                    assert_eq!(release["payload"]["key"], released('x'));
                }
                assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)), "unexpected extra key");
            })
            .await;
            let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
            ctl.answer_within = Duration::from_millis(40);
            let (input, mut reports, failures) = input_with_failures(&ctl, true);
            let hold = physical_press(&input, 'x');
            settled(&input).await;
            assert_eq!(hold.press.reached_terminal.get(), Some(&true));
            if unsent {
                ctl.close();
            }
            hold.release(released('x'));
            settled(&input).await;
            assert_eq!(
                reports.try_recv().ok().as_deref(),
                Some(if unsent { "Key release not sent." } else { "Couldn't confirm the key was released." })
            );
            failures.check(&[if unsent { InputFailure::NotSubmitted } else { InputFailure::Deadline }]);
            if !unsent {
                ctl.close();
            }
            peer.await.unwrap();
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MouseDisconnect {
        BeforeRelease,
        ReleaseQueued,
        PressUnanswered,
        ReleaseUnanswered,
    }

    async fn mouse_disconnect(case: MouseDisconnect) {
        use MouseDisconnect::*;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (disconnect, wait) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let accept = || async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                let rev = crate::control::API_REVISION;
                ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
                ws
            };
            let mut ws = accept().await;
            let press = next_request(&mut ws).await;
            assert_eq!(data(&press), "\x1b[<0;1;1M");
            if case != PressUnanswered {
                answer(&mut ws, &press, json!({})).await;
            }
            if case == ReleaseQueued {
                assert_eq!(data(&next_request(&mut ws).await), "blocker");
            }
            if case == ReleaseUnanswered {
                assert_eq!(data(&next_request(&mut ws).await), "\x1b[<0;1;1m");
            }
            wait.await.unwrap();
            drop(ws);

            let mut ws = accept().await;
            if matches!(case, BeforeRelease | ReleaseQueued) {
                let release = next_request(&mut ws).await;
                assert_eq!(release["method"], "block.method");
                assert_eq!(release["payload"]["session_id"], "s");
                assert_eq!(release["payload"]["block_id"], "b");
                assert_eq!(data(&release), "\x1b[<0;1;1m");
                answer(&mut ws, &release, json!({})).await;
            }
            nothing_more(&mut ws).await;
        });
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        let hold = input.mouse_press(ctl.connection(), "s", "b", b"\x1b[<0;1;1M".to_vec()).unwrap();
        if case != PressUnanswered {
            settled(&input).await;
        }
        if case == ReleaseQueued {
            input.write("s", "b", b"blocker");
        }
        let release = b"\x1b[<0;1;1m".to_vec();
        let (mut recovered, hold) = if matches!(case, ReleaseQueued | ReleaseUnanswered) {
            (Some(hold.release(release.clone())), None)
        } else {
            (None, Some(hold))
        };
        disconnect.send(()).unwrap();
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(!ctl.is_up());
        if let Some(hold) = hold {
            recovered = Some(hold.release(release));
        }
        let Some(Event::Back { connection, .. }) = events.recv().await else { panic!("did not reconnect") };
        let mut recovered = recovered.unwrap();
        recovered.recover(connection);
        recovered.recover(connection);
        peer.await.unwrap();
        ctl.close();
    }

    #[tokio::test]
    async fn mouse_release_during_disconnect_reaches_the_original_pane_once() {
        tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::BeforeRelease)).await.unwrap();
    }

    #[tokio::test]
    async fn queued_mouse_release_is_recovered_if_the_connection_drops_before_it_sends() {
        tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::ReleaseQueued)).await.unwrap();
    }

    #[tokio::test]
    async fn unanswered_mouse_press_does_not_authorize_a_release() {
        tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::PressUnanswered)).await.unwrap();
    }

    #[tokio::test]
    async fn unanswered_mouse_release_is_never_retried() {
        tokio::time::timeout(Duration::from_secs(5), mouse_disconnect(MouseDisconnect::ReleaseUnanswered))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_reserved_write_receipt_distinguishes_an_unanswered_write_from_a_discarded_one() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            assert_eq!(data(&next_request(&mut ws).await), "first");
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = Duration::from_millis(100);
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        let first = input.reserve_paste("s", "b", false).unwrap();
        let second = input.reserve_paste("s", "b", false).unwrap();
        let mut discarded = second.fill_with_receipt("discarded").unwrap();
        assert!(matches!(discarded.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        let dispatched = first.fill_with_receipt("first").unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), dispatched).await.unwrap(), Ok(()));
        assert!(tokio::time::timeout(Duration::from_secs(2), discarded).await.unwrap().is_err());
        assert!(reports.recv().await.unwrap().contains("may still arrive"));
        failures.check(&[InputFailure::Deadline, InputFailure::WaitingDiscarded]);
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_mouse_release_discarded_on_a_live_connection_is_settled() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let press = next_request(&mut ws).await;
            assert_eq!(data(&press), "press");
            answer(&mut ws, &press, json!({})).await;
            let blocker = next_request(&mut ws).await;
            assert_eq!(data(&blocker), "blocker");
            let error = json!({"type":"response", "id":blocker["id"], "seq":0,
                "error":{"code":"refused", "message":"no write"}});
            ws.send(Message::text(error.to_string())).await.unwrap();
            nothing_more(&mut ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        let (input, mut errors) = input(&ctl);
        let hold = input.mouse_press(ctl.connection(), "s", "b", b"press".to_vec()).unwrap();
        settled(&input).await;
        input.write("s", "b", b"blocker");
        let release = hold.release(b"release".to_vec());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), errors.recv()).await.unwrap().unwrap().contains("refused")
        );
        assert!(ctl.is_up());
        assert!(!release.pending(), "discarded release was left pending");
        peer.await.unwrap();
        ctl.close();
    }

    #[tokio::test]
    async fn a_deferred_release_discarded_on_a_live_connection_is_not_recoverable() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let press = next_request(&mut ws).await;
            assert_eq!(data(&press), "press");
            answer(&mut ws, &press, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        let (input, _) = input(&ctl);
        let hold = input.mouse_press(ctl.connection(), "s", "b", b"press".to_vec()).unwrap();
        settled(&input).await;
        let (release, write) = hold.prepare_release(b"release".to_vec());
        assert!(release.pending());
        write.unwrap().discard_after_failure();
        assert!(!release.pending());
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn input_waiting_when_the_connection_drops_is_never_sent_after_reconnecting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            for round in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                let w = welcome(crate::control::API_REVISION, 0, crate::control::API_REVISION, "token", true);
                ws.send(Message::text(w.to_string())).await.unwrap();
                if round == 0 {
                    let press = next_request(&mut ws).await;
                    assert_eq!(press["payload"]["key"], typed('p'));
                    answer(&mut ws, &press, json!({})).await;
                    assert_eq!(data(&next_request(&mut ws).await), "a");
                    // Dropped without an answer.
                    continue;
                }
                let c = next_request(&mut ws).await;
                assert_eq!(data(&c), "c", "input from before the reconnect was sent");
                answer(&mut ws, &c, json!({})).await;
                assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
            }
        });
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, true);

        let accepted_release = physical_press(&input, 'p');
        settled(&input).await;
        let reserved = input.reserve_paste("s", "idle", true).unwrap();
        input.write("s", "idle", b"waiting behind the reservation");
        input.write("s", "b", b"a");
        input.write("s", "b", b"b");
        physical_press(&input, 'x').release(released('x'));
        let late_release = physical_press(&input, 'y');
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(matches!(events.recv().await, Some(Event::Back { .. })));
        assert!(reports.recv().await.unwrap().contains("lost the connection"));
        reserved.fill("text read on the old connection");
        settled(&input).await;
        late_release.release(released('y'));
        accepted_release.release(released('p'));
        input.write("s", "b", b"c");
        settled(&input).await;
        failures.check(&[
            InputFailure::ReplyLost,
            InputFailure::WaitingDiscarded,
            InputFailure::NotSubmitted,
            InputFailure::WaitingDiscarded,
        ]);
        ctl.close();
        peer.await.unwrap();
    }

    async fn refuse_key(ws: &mut PeerWs, request: &Value) {
        let reply = json!({"type": "response", "id": request["id"], "seq": 0,
            "error": {"code": "not_found", "message": "block not found"}});
        ws.send(Message::text(reply.to_string())).await.unwrap();
    }

    fn check_late_key_answer(refused: bool, fresh: bool) {
        let control = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        // Let control receive the old reply and reconnect without running the input callback.
        let answers = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (release_fresh, release) = oneshot::channel();
        let (ctl, input, mut reports, peer) = control.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (queued, waiting) = oneshot::channel();
            let peer = tokio::spawn(async move {
                let accept = || async {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                    ws.next().await.unwrap().unwrap();
                    let rev = crate::control::API_REVISION;
                    ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
                    ws
                };
                let mut first = accept().await;
                let key = next_request(&mut first).await;
                assert_eq!(key["method"], "client.key");
                waiting.await.unwrap();
                if refused {
                    refuse_key(&mut first, &key).await;
                } else {
                    answer(&mut first, &key, json!({})).await;
                }
                drop(first);

                let mut second = accept().await;
                let mut requests = Vec::new();
                let mut release = Some(release);
                for _ in 0..8 {
                    match second.next().await.unwrap().unwrap() {
                        Message::Text(text) => {
                            let request: Value = serde_json::from_str(&text).unwrap();
                            let data = &request["payload"]["args"]["data"];
                            requests.push((request["method"].clone(), data.clone()));
                            // Keep the new lane busy until the old callback has discarded its own queue.
                            if data == "fresh"
                                && let Some(release) = release.take()
                            {
                                release.await.unwrap();
                            }
                            answer(&mut second, &request, json!({})).await;
                        }
                        Message::Close(_) => return requests,
                        msg => panic!("unexpected frame on the new socket: {msg:?}"),
                    }
                }
                panic!("extra requests on the new socket: {requests:?}");
            });
            let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
            let (tx, reports) = mpsc::unbounded_channel();
            let input = TerminalInput::new(ctl.clone(), answers.handle().clone(), move |msg| {
                let _ = tx.send(msg);
            });
            input.key_to_block("s", "b", typed('k'));
            input.write("s", "b", b"before disconnect");
            queued.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                assert!(matches!(events.recv().await, Some(Event::Lost(_))));
                assert!(matches!(events.recv().await, Some(Event::Back { connection: 2, .. })));
            })
            .await
            .expect("control did not reconnect");
            if fresh {
                input.write("s", "b", b"fresh");
                input.write("s", "b", b"also fresh");
            }
            (ctl, input, reports, peer)
        });
        let report = answers.block_on(async {
            let early_report = if fresh {
                let report = tokio::time::timeout(Duration::from_secs(5), reports.recv()).await.ok().flatten();
                release_fresh.send(()).unwrap();
                report
            } else {
                None
            };
            settled(&input).await;
            early_report.or_else(|| reports.try_recv().ok())
        });
        let requests = control.block_on(async {
            ctl.close();
            tokio::time::timeout(Duration::from_secs(5), peer).await.expect("peer did not close").unwrap()
        });
        let expected = if fresh {
            vec![(json!("block.method"), json!("fresh")), (json!("block.method"), json!("also fresh"))]
        } else {
            vec![]
        };
        assert_eq!(requests, expected, "unexpected lane traffic on the new socket");
        let report = report.expect("old waiting input was not reported as dropped");
        assert!(report.contains("terminal input was dropped") && report.contains("connection"), "{report}");
        assert!(!report.contains("may still arrive"), "{report}");
        assert!(reports.try_recv().is_err(), "reported more than one drop");
    }

    #[test]
    fn a_refused_key_does_not_release_old_input_after_a_reconnect() {
        check_late_key_answer(true, false);
    }

    #[test]
    fn an_answered_key_does_not_release_old_input_after_a_reconnect() {
        check_late_key_answer(false, false);
    }

    #[test]
    fn a_late_key_refusal_does_not_touch_fresh_input_for_the_same_block() {
        check_late_key_answer(true, true);
    }

    fn physical_press(input: &TerminalInput, c: char) -> KeyHold {
        input
            .physical_key("s", "b", typed(c), &[], PhysicalKey { code: u32::from(c), pair_release: true }, false)
            .unwrap()
    }

    fn released(c: char) -> Value {
        let mut key = crate::keys::RexKey::typed(c);
        key.action = "release";
        key.text.clear();
        key.to_json()
    }

    #[tokio::test]
    async fn a_refused_press_drops_its_release_but_not_the_next_key() {
        for observed in [false, true] {
            refused_press(observed).await;
        }
    }

    async fn refused_press(observed: bool) {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let press = next_request(&mut ws).await;
            assert_eq!(press["payload"]["key"], typed('a'));
            nothing_more(&mut ws).await;
            refuse_key(&mut ws, &press).await;
            let next = next_request(&mut ws).await;
            assert_eq!(next["payload"]["key"], typed('b'));
            answer(&mut ws, &next, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, observed);
        physical_press(&input, 'a').release(released('a'));
        input.key("s", Some("b"), typed('b'), &[]);
        settled(&input).await;
        assert_eq!(reports.try_recv().as_deref(), Ok("That pane is gone. Focus another pane."));
        assert!(reports.try_recv().is_err());
        failures.check(if observed { &[InputFailure::Refused] } else { &[] });
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn discarding_a_queued_release_unblocks_a_repress_and_repeat_in_another_lane() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), "paste");
            nothing_more(&mut ws).await;
            refuse_key(&mut ws, &write).await;
            for action in ["press", "repeat"] {
                let key = next_request(&mut ws).await;
                assert!(key["payload"].get("block_id").is_none());
                assert_eq!(key["payload"]["key"]["action"], action);
                answer(&mut ws, &key, json!({})).await;
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        input.write("s", "b", b"paste");
        physical_press(&input, 'a').release(released('a'));
        let physical = PhysicalKey { code: u32::from('a'), pair_release: false };
        input.physical_key("s", "other", typed('a'), &[], physical, false);
        let mut repeat = typed('a');
        repeat["action"] = json!("repeat");
        input.physical_key("s", "other", repeat, &[], physical, false);
        settled(&input).await;
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_refused_key_releases_waiting_input_on_the_same_connection() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            nothing_more(&mut ws).await;
            refuse_key(&mut ws, &key).await;
            let write = next_request(&mut ws).await;
            assert_eq!(write["method"], "block.method");
            assert_eq!(data(&write), "following write");
            answer(&mut ws, &write, json!({})).await;
            let next = ws.next().await.unwrap().unwrap();
            assert!(matches!(next, Message::Close(_)), "unexpected frame: {next:?}");
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        input.key_to_block("s", "b", typed('k'));
        input.write("s", "b", b"following write");
        settled(&input).await;
        assert_eq!(
            reports.try_recv().as_deref(),
            Ok("That pane is gone. Focus another pane."),
            "an addressed key refused because its pane disappeared needs a notice"
        );
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.expect("peer did not close").unwrap();
    }

    #[tokio::test]
    async fn script_failures_report_without_replaying_the_key_or_echoing_server_details() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            for (c, code) in [('k', "internal"), ('t', "timeout")] {
                let request = next_request(&mut ws).await;
                assert_eq!(request["method"], "client.key");
                assert_eq!(request["payload"]["key"], typed(c));
                ws.send(Message::text(
                    json!({"type":"response", "id":request["id"], "seq":0,
                    "error":{"code":code, "message":"fixture-only detail"}})
                    .to_string(),
                ))
                .await
                .unwrap();
            }
            let next = next_request(&mut ws).await;
            assert_eq!(next["payload"]["key"], typed('s'));
            answer(&mut ws, &next, json!({"handled": true})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        for (c, notice) in
            [('k', "The shortcut failed. Check its script."), ('t', "The shortcut took too long. Check its script.")]
        {
            input.key("s", Some("b"), typed(c), &[]);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), reports.recv()).await.unwrap().as_deref(),
                Some(notice)
            );
        }
        input.key("s", Some("b"), typed('s'), &[]);
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn joined_bytes_fit_the_message_limit_and_keep_characters_whole() {
        // Three 400 KB chunks, two of which fit the fixture's 1 MiB limit
        // together, then one longer than the limit by itself.
        let chunk = "é".repeat(200_000);
        let long = "日".repeat(400_000);
        let expected = format!("a{chunk}{chunk}{chunk}{long}");
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let mut got = String::new();
            let mut sizes = Vec::new();
            while got.len() < expected.len() {
                let r = next_request(&mut ws).await;
                assert!(r.to_string().len() <= 1_048_576);
                got.push_str(data(&r));
                sizes.push(data(&r).len());
                answer(&mut ws, &r, json!({})).await;
            }
            assert_eq!(got, expected);
            assert_eq!(sizes[..3], [1, 800_000, 400_000]);
            assert_eq!(sizes.len(), 5);
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);

        input.write("s", "b", b"a");
        for _ in 0..3 {
            input.write("s", "b", chunk.as_bytes());
        }
        input.write("s", "b", long.as_bytes());
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_paste_keeps_its_place_and_nothing_lands_between_its_pieces() {
        // Over the fixture server's 1 MiB limit, so it takes two pieces.
        let text = "é".repeat(600_000);
        let expected = format!("\x1b[200~{text}\x1b[201~\r");
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let first = next_request(&mut ws).await;
            let view = next_request(&mut ws).await;
            assert_eq!(view["method"], "session.view", "the paste didn't go before a request sent after it");
            nothing_more(&mut ws).await;
            answer(&mut ws, &first, json!({})).await;
            let second = next_request(&mut ws).await;
            nothing_more(&mut ws).await;
            answer(&mut ws, &second, json!({})).await;
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            answer(&mut ws, &key, json!({})).await;
            let got = format!("{}{}", data(&first), data(&second));
            assert_eq!(got, expected);
            assert_eq!(got.matches("\x1b[200~").count(), 1);
            assert_eq!(got.matches("\x1b[201~").count(), 1);
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);

        input.paste("s", "b", &text, true);
        ctl.send("session.view", json!({}));
        input.write("s", "b", b"\r");
        input.key("s", Some("b"), typed('x'), &[]);
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_view_change_reports_waiting_keys_once_and_keeps_the_addressed_paste() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), "paste");
            answer(&mut ws, &write, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        let paste = input.reserve_paste("s", "b", false).unwrap();
        for c in ['x', 'y'] {
            input.key("s", Some("b"), typed(c), &[]);
        }
        input.invalidate_unaddressed_keys();
        input.invalidate_unaddressed_keys();
        assert!(reports.try_recv().unwrap().contains("Queued input"));
        paste.fill("paste");
        settled(&input).await;
        failures.check(&[InputFailure::WaitingDiscarded]);
        assert!(reports.try_recv().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_reserved_paste_follows_earlier_input_and_finishes_before_enter() {
        let text = "é".repeat(600_000) + "\x1b[201~\n";
        let expected = format!("\x1b[200~{}\n\x1b[201~", "é".repeat(600_000));
        let (ready, wait) = oneshot::channel();
        let enter = crate::keys::RexKey::named("enter").to_json();
        let expected_enter = enter.clone();
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let earlier = next_request(&mut ws).await;
            assert_eq!(data(&earlier), "earlier");
            answer(&mut ws, &earlier, json!({})).await;
            nothing_more(&mut ws).await;
            ready.send(()).unwrap();

            let mut got = String::new();
            for _ in 0..2 {
                let piece = next_request(&mut ws).await;
                assert_eq!(piece["payload"]["session_id"], "s");
                assert_eq!(piece["payload"]["block_id"], "b");
                assert!(piece.to_string().len() <= 1_048_576);
                got.push_str(data(&piece));
                nothing_more(&mut ws).await;
                answer(&mut ws, &piece, json!({})).await;
            }
            assert_eq!(got, expected);
            let enter = next_request(&mut ws).await;
            assert_eq!(enter["payload"]["key"], expected_enter);
            assert!(enter["payload"].get("block_id").is_none());
            answer(&mut ws, &enter, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        input.write("s", "b", b"earlier");
        let paste = input.reserve_paste("s", "b", true).unwrap();
        input.key("s", Some("b"), enter, &[]);
        tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
        paste.fill(&text);
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_reserved_paste_unblocks_later_paste_and_key_releases() {
        let (ready, wait) = oneshot::channel();
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let press = next_request(&mut ws).await;
            assert_eq!(press["payload"]["key"], typed('a'));
            assert!(press["payload"].get("block_id").is_none());
            answer(&mut ws, &press, json!({})).await;
            nothing_more(&mut ws).await;
            ready.send(()).unwrap();

            let paste = next_request(&mut ws).await;
            assert_eq!(data(&paste), "x\ry\r");
            nothing_more(&mut ws).await;
            answer(&mut ws, &paste, json!({})).await;
            for key in [released('a'), typed('a')] {
                let request = next_request(&mut ws).await;
                assert_eq!(request["payload"]["key"], key);
                assert!(request["payload"].get("block_id").is_none());
                answer(&mut ws, &request, json!({})).await;
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        let hold = physical_press(&input, 'a');
        let cancelled = input.reserve_paste("s", "b", true).unwrap();
        let later = input.reserve_paste("s", "b", false).unwrap();
        hold.release(released('a'));
        let physical = PhysicalKey { code: u32::from('a'), pair_release: false };
        input.physical_key("s", "other", typed('a'), &[], physical, false);
        later.fill("x\r\ny\n");
        tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
        drop(cancelled);
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn explicitly_addressed_physical_key_keeps_the_pane_through_release() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            for action in ["press", "repeat", "release"] {
                let key = next_request(&mut ws).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["key"]["action"], action);
                assert_eq!(key["payload"]["block_id"], "b");
                answer(&mut ws, &key, json!({})).await;
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        let physical = PhysicalKey { code: u32::from('a'), pair_release: true };
        let hold = input.physical_key("s", "b", typed('a'), &[], physical, true).unwrap();
        let mut repeat = typed('a');
        repeat["action"] = json!("repeat");
        hold.repeat(repeat, &[]);
        hold.release(released('a'));
        settled(&input).await;
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_concurrent_pump_preserves_the_deferred_key_discard_observation() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let key = next_request(&mut ws).await;
            assert_eq!(key["payload"]["key"], typed('b'));
            answer(&mut ws, &key, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        let connection = ctl.connection();
        let (deferred, _) = input.key_after_focus(connection, "s", typed('a'), &[], None, true);

        // Pump the same lane just before the discard can take its lock.
        let other = input.clone();
        BEFORE_DEFERRED_KEY_LOCK.set(Some(Box::new(move || {
            thread::spawn(move || other.key_after_focus(connection, "s", typed('b'), &[], None, false)).join().unwrap();
        })));
        deferred.unwrap().discard();

        settled(&input).await;
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
        assert!(reports.try_recv().is_err());
        failures.check(&[InputFailure::WaitingDiscarded]);
    }

    #[tokio::test]
    async fn a_tap_queued_behind_focus_sends_press_then_release_or_neither_if_cancelled() {
        for observed in [false, true] {
            tap_queued_behind_focus(observed).await;
        }
    }

    async fn tap_queued_behind_focus(observed: bool) {
        for send_press in [true, false] {
            let (check, checked) = oneshot::channel();
            let (endpoint, peer) = serve_one(move |mut ws| async move {
                nothing_more(&mut ws).await;
                let _ = check.send(());
                if send_press {
                    for action in ["press", "repeat", "release"] {
                        let key = next_request(&mut ws).await;
                        assert_eq!(key["payload"]["key"]["action"], action);
                        assert!(key["payload"].get("block_id").is_none());
                        answer(&mut ws, &key, json!({})).await;
                    }
                }
                let key = next_request(&mut ws).await;
                assert_eq!(key["payload"]["key"], typed('a'));
                assert_eq!(key["payload"]["block_id"], "b");
                answer(&mut ws, &key, json!({})).await;
                assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
            })
            .await;
            let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
            let (input, mut reports, failures) = input_with_failures(&ctl, observed);
            let physical = PhysicalKey { code: u32::from('a'), pair_release: true };
            let (deferred, hold) = input.key_after_focus(ctl.connection(), "s", typed('a'), &[], Some(physical), true);
            let hold = hold.unwrap();
            let mut repeat = typed('a');
            repeat["action"] = json!("repeat");
            hold.repeat(repeat, &[]);
            hold.release(released('a'));
            input.physical_key("s", "b", typed('a'), &[], PhysicalKey { pair_release: false, ..physical }, true);
            checked.await.unwrap();
            if send_press {
                deferred.unwrap().send().await;
            } else {
                deferred.unwrap().discard();
            }
            settled(&input).await;
            assert!(reports.try_recv().is_err());
            failures.check(if observed && !send_press { &[InputFailure::WaitingDiscarded] } else { &[] });
            ctl.close();
            tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn the_first_reserved_paste_accepts_a_full_clipboard_with_enter_waiting_behind_it() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let earlier = next_request(&mut ws).await;
            assert_eq!(data(&earlier), "before");
            answer(&mut ws, &earlier, json!({})).await;
            let mut received = 0;
            // The fixture's 1 MiB request limit leaves room for less than 1 MiB of paste per request.
            for index in 0..17 {
                let piece = next_request(&mut ws).await;
                assert_eq!(piece["method"], "block.method");
                let mut text = data(&piece);
                if index == 0 {
                    text = text.strip_prefix("\x1b[200~").unwrap();
                } else if index == 16 {
                    text = text.strip_suffix("\x1b[201~").unwrap();
                }
                assert!(text.bytes().all(|b| b == b'x'));
                received += text.len();
                answer(&mut ws, &piece, json!({})).await;
            }
            assert_eq!(received, MOST_QUEUED);
            let enter = next_request(&mut ws).await;
            assert_eq!(enter["method"], "client.key");
            assert!(enter["payload"].get("block_id").is_none());
            answer(&mut ws, &enter, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        input.write("s", "b", b"before");
        let paste = input.reserve_paste("s", "b", true).unwrap();
        input.key("s", Some("b"), crate::keys::RexKey::named("enter").to_json(), &[]);
        paste.fill(&"x".repeat(MOST_QUEUED));
        assert!(reports.try_recv().is_err());
        settled(&input).await;
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_later_reserved_paste_past_the_bound_is_dropped_whole_and_releases_the_lane() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), "later");
            answer(&mut ws, &write, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        let first = input.reserve_paste("s", "b", true).unwrap();
        let paste = input.reserve_paste("s", "b", true).unwrap();
        drop(first);
        paste.fill(&"x".repeat(MOST_QUEUED));
        assert!(reports.try_recv().unwrap().contains("too far behind"));
        input.write("s", "b", b"later");
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn closing_input_discards_paste_reservations_and_what_waits_behind_them() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports) = input(&ctl);
        let paste = input.reserve_paste("s", "b", true).unwrap();
        input.write("s", "b", b"later");
        input.close();
        paste.fill("stale");
        assert!(input.reserve_paste("s", "b", true).is_none());
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_delayed_release_cannot_wait_for_a_later_release_of_the_same_key() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            for expected in [typed('a'), released('a'), typed('a'), released('a')] {
                let key = next_request(&mut ws).await;
                assert_eq!(key["payload"]["key"], expected);
                answer(&mut ws, &key, json!({})).await;
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        let old = physical_press(&input, 'a');
        let release = old.release_ordered(released('a')).unwrap();
        let physical = PhysicalKey { code: 'a' as u32, pair_release: true };
        let (press, hold) = input.key_after_focus(ctl.connection(), "s", typed('a'), &[], Some(physical), true);
        let second_release = hold.unwrap().release_ordered(released('a')).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            release.send().await;
            press.unwrap().send().await;
            second_release.send().await;
        })
        .await
        .expect("the delayed release must not wait for a later release");
        settled(&input).await;
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn focus_fence_waits_for_earlier_focus_keys_to_be_answered() {
        let (seen, observed) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["key"], typed('k'));
            seen.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
            nothing_more(&mut ws).await;
            answer(&mut ws, &key, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, _reports) = input(&ctl);
        input.key_after_focus(ctl.connection(), "s", typed('k'), &[], None, false);
        let mut fence = input.focus_fence(ctl.connection(), "s");
        tokio::time::timeout(Duration::from_secs(5), observed).await.unwrap().unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut fence).await.is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), fence).await.unwrap().unwrap();
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn paste_completion_waits_for_the_last_write_and_resolves_when_dropped() {
        let (seen, observed) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), "paste");
            seen.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
            nothing_more(&mut ws).await;
            answer(&mut ws, &write, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (terminal_input, _reports) = input(&ctl);
        let mut paste = terminal_input.reserve_paste("s", "b", false).unwrap();
        let mut completion = paste.completion();
        assert!(paste.fill("paste"));
        tokio::time::timeout(Duration::from_secs(5), observed).await.unwrap().unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut completion).await.is_err());
        release.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), completion).await.unwrap(),
            Ok(PasteWrite::Acknowledged)
        );
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();

        let (endpoint, peer) = serve_one(|mut ws| async move {
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (terminal_input, _reports) = input(&ctl);
        let mut paste = terminal_input.reserve_paste("s", "b", false).unwrap();
        let completion = paste.completion();
        drop(paste);
        assert!(tokio::time::timeout(Duration::from_secs(5), completion).await.unwrap().is_err());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_reservation_reports_the_bracketed_mode_it_captured() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (terminal_input, _reports) = input(&ctl);
        assert!(terminal_input.reserve_paste("s", "b", true).unwrap().bracketed());
        assert!(!terminal_input.reserve_paste("s", "b", false).unwrap().bracketed());
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn input_past_the_bound_is_dropped_whole_and_reported() {
        for observed in [false, true] {
            input_past_bound(observed).await;
        }
    }

    async fn input_past_bound(observed: bool) {
        // The queue counts bytes. Four-byte characters keep the same pressure
        // on the lane with fewer iterations through the text splitter.
        let big = "🦀".repeat((10 << 20) / "🦀".len()).into_bytes();
        let want = 1 + big.len() + 1;
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let mut got = 0;
            while got < want {
                let r = next_request(&mut ws).await;
                got += data(&r).len();
                answer(&mut ws, &r, json!({})).await;
            }
            assert_eq!(got, want);
            while let Some(Ok(m)) = ws.next().await {
                assert!(!m.is_text(), "more was sent: {m:?}");
            }
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, observed);

        let connection = ctl.connection();
        assert!(input.write_on_connection(connection, "s", "b", b"a").is_some());
        assert!(input.write_on_connection(connection, "s", "b", &big).is_some());
        assert!(input.write_on_connection(connection, "s", "b", &big).is_none());
        assert!(reports.try_recv().unwrap().contains("too far behind"));
        assert!(input.write_on_connection(connection, "s", "b", &big).is_none());
        assert!(input.write_on_connection(connection, "s", "b", b"z").is_some());
        settled(&input).await;
        input.close();
        assert!(input.write_on_connection(connection, "s", "b", b"closed").is_none());
        assert!(reports.try_recv().is_err(), "overflow still has one toast");
        failures.check(if observed { &[InputFailure::NotSubmitted, InputFailure::NotSubmitted] } else { &[] });
        ctl.close();
        peer.await.unwrap();
    }
}
