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
    control::{Control, RpcKind, is_not_submitted, is_outcome_unknown, is_unanswered, rpc_error_code, rpc_error_kind},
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
    /// Server focus (connection, session, block), so key routing knows when it is unavailable.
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
        owner: Option<oneshot::Sender<OwnedWrite>>,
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

#[derive(Default)]
struct Receipts {
    sent: Vec<oneshot::Sender<()>>,
    owner: Option<oneshot::Sender<OwnedWrite>>,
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
        self.finish_release(key, false, false);
    }

    pub fn repeat_ordered(&self, key: Value, prefix: &[String]) -> Option<DeferredFocusKey> {
        self.defer(focus_key_payload(&self.session, key, prefix), KeyPair::None)
    }

    pub fn release_ordered(self, key: Value) -> Option<DeferredFocusKey> {
        self.finish_release(key, true, false)
    }

    /// Uses the press lane when focus may have changed before the client heard about it.
    pub fn release_for_focus_change(self, key: Value, ordered: bool) -> Option<DeferredFocusKey> {
        self.finish_release(key, ordered, true)
    }

    fn finish_release(self, key: Value, ordered: bool, pin: bool) -> Option<DeferredFocusKey> {
        if self.press.reached_terminal.get() == Some(&false) {
            return None;
        }
        let mut payload = focus_key_payload(&self.session, key, &[]);
        if pin && let LaneTarget::Block(block) = &self.lane.target {
            payload["block_id"] = json!(block);
        }
        let pair = KeyPair::Release(self.press.clone());
        if ordered {
            self.defer(payload, pair)
        } else {
            self.submit(self.held_key(payload, pair, None));
            None
        }
    }

    fn defer(&self, payload: Value, pair: KeyPair) -> Option<DeferredFocusKey> {
        let (sent, submitted) = oneshot::channel();
        let mut key = self.held_key(payload, pair, None);
        let mut job = DeferredFocusKey {
            input: self.input.clone(),
            lane: self.lane.clone(),
            addressed: key.payload["block_id"].as_str().map(str::to_owned),
            ready: None,
            submitted: Some(submitted),
            pending: None,
        };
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

/// What became of a paste whose caller reports its own failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedWrite {
    Acknowledged,
    /// Rex refused it, or it was never submitted.
    NotDelivered,
    /// It may still arrive.
    Unconfirmed,
}

impl OwnedWrite {
    fn classify(result: &Result<Value>) -> Self {
        match result {
            Ok(_) => Self::Acknowledged,
            Err(e) if is_not_submitted(e) => Self::NotDelivered,
            // An `internal` or timed-out reply doesn't say whether the bytes were written.
            Err(e) if !matches!(rpc_error_kind(e), None | Some(RpcKind::TimedOut | RpcKind::Other)) => {
                Self::NotDelivered
            }
            Err(_) => Self::Unconfirmed,
        }
    }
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

    /// Fills this position with one request whose failure only the caller hears. It closes if never submitted.
    pub fn fill_owned(self, text: &str) -> Option<oneshot::Receiver<OwnedWrite>> {
        let mut items = paste_items(text, self.bracketed, self.budget);
        let [Item::Bytes { owner, .. }] = items.as_mut_slice() else { return None };
        let (tx, rx) = oneshot::channel();
        *owner = Some(tx);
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
        Self::Bytes { bytes, len, paste_end: None, receipt: None, owner: None }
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

    /// Drops input for unavailable blocks quietly, including server-focus keys, rather than replaying it after recovery.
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

    /// Records expected server focus early so queued keys to an unavailable target are discarded.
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
            let owned = matches!(items.last(), Some(Item::Bytes { owner: Some(_), .. }));
            let report = if !self.is_live(id.connection) {
                let lost = !lane.queue.is_empty() || !(items.is_empty() || owned);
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
                    if owned { None } else { tell(told, QUEUE_FULL.into()) }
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
                    self.start(id, kind, key.payload, press, Receipts::default(), key.outcome_known);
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
                    self.start_write(id, &lane.session, report.bytes(), Receipts::default());
                    return;
                }
                Some(Item::Bytes { .. }) if matches!(lane.busy, Busy::Idle) => {
                    let LaneTarget::Block(block_id) = &id.target else { unreachable!() };
                    // Disconnected, the request fails whatever its size.
                    let budget = budget(&self.ctl, &lane.session, block_id).unwrap_or(0);
                    let (mut data, mut used, mut receipts) = (Vec::new(), 0, Receipts::default());
                    let mut paste_end = None;
                    while let Some(&Item::Bytes { len, ref owner, .. }) = lane.queue.front() {
                        // An owner reports only its own bytes.
                        if !data.is_empty() && (used + len > budget || owner.is_some()) {
                            break;
                        }
                        let Some(Item::Bytes { bytes, paste_end: ends, receipt, owner, .. }) = lane.queue.pop_front()
                        else {
                            unreachable!()
                        };
                        used += len;
                        lane.queued -= bytes.len();
                        data.extend(bytes);
                        receipts.sent.extend(receipt);
                        receipts.owner = owner;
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

    fn start_write(self: &Arc<Self>, id: &LaneId, session_id: &str, bytes: &[u8], receipts: Receipts) {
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
        receipts: Receipts,
        outcome_known: Option<oneshot::Sender<bool>>,
    ) {
        let method = match kind {
            Kind::Write => "block.method",
            Kind::Key | Kind::Release => "client.key",
        };
        let (sent, mut dispatched) = if receipts.sent.is_empty() {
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
                for receipt in receipts.sent {
                    let _ = receipt.send(());
                }
            }
            if let Some(known) = outcome_known {
                let _ = known.send(!result.as_ref().is_err_and(is_outcome_unknown));
            }
            let owned = receipts.owner.is_some();
            if let Some(owner) = receipts.owner {
                let _ = owner.send(OwnedWrite::classify(&result));
            }
            shared.answered(&id, kind, result, press, capture, owned);
        });
    }

    fn answered(
        self: &Arc<Self>,
        id: &LaneId,
        kind: Kind,
        result: Result<Value>,
        press: Option<PendingPress>,
        capture: Option<u64>,
        owned: bool,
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
                    let quiet = owned && lane.queue.is_empty();
                    let discarded = lane.discard_queue(id.connection, order, self.is_live(id.connection), capture);
                    // A new press can replace an earlier notice even if nothing was acknowledged.
                    let notice = if quiet {
                        None
                    } else if refused_key || uncertain_key {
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
    press.settle(delivered);
    order.finished += 1;
}

fn tell(told: &mut bool, msg: String) -> Option<String> {
    (!std::mem::replace(told, true)).then_some(msg)
}

#[cfg(test)]
mod availability_tests;
#[cfg(test)]
mod key_tests;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod paste_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_tests;
