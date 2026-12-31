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
    fs_transfer::TransferCommit,
    pane::Pane,
    paste::{budget, encoded_len, pieces, split_text},
    terminal_drop::text,
};

mod keys;
mod mouse;
mod ordering;
mod paste;
use keys::KeyGate;
pub use keys::{DeferredFocusKey, KeyHold, PasteKeyTarget, PhysicalKey, QueuedKeyTarget};
pub use mouse::{MouseHold, MouseRelease, MouseWrite};
use mouse::{MouseReport, Press as MousePress};
pub use paste::{PasteReservation, PasteWrite};
use paste::{paste_items, write_items};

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
pub const PASTE_UNCONFIRMED: &str = "Paste unconfirmed. Check the pane before pasting again.";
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
        } else if is_outcome_unknown(error) || error.is::<text::Unconfirmed>() {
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
    TextDrop { paste_end: Option<oneshot::Sender<PasteWrite>>, commit: Arc<TransferCommit> },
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
    TextDrop {
        text: String,
        paste_end: Option<oneshot::Sender<PasteWrite>>,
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
    ready: Option<Arc<KeyGate>>,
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
        if key.payload["block_id"].is_null() && key.paste_target().is_none() {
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
    fn paste_target(&self) -> Option<&PasteKeyTarget> {
        self.ready.as_ref()?.paste.as_ref()
    }

    fn block(&self) -> Option<&str> {
        self.payload["block_id"].as_str().or_else(|| self.paste_target()?.block())
    }

    fn new(payload: Value, pair: KeyPair, code: Option<u32>, ready: Option<Arc<KeyGate>>) -> Self {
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
            Self::TextDrop { text, .. } => text.len(),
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
        for lane in state.lanes.values_mut() {
            lane.cancel_text_drop();
        }
        state.lanes.clear();
        state.order = InputOrder::default();
    }

    /// Leave an old attachment without committing a pending drop or its following input.
    pub fn cancel_text_drops(&self) {
        let mut state = self.shared.state.lock().unwrap();
        let State { lanes, order, .. } = &mut *state;
        let finished = order.finished;
        lanes.retain(|id, lane| {
            if lane.cancel_text_drop() || lane.queue.iter().any(|item| matches!(item, Item::TextDrop { .. })) {
                lane.discard_queue(id.connection, order, self.shared.is_live(id.connection), None);
            }
            !lane.idle()
        });
        self.shared.pump_waiting(lanes, order, finished);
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
                    && !key.ready.as_ref().is_some_and(|ready| ready.send.get() == Some(&false)))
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
                    lane.cancel_text_drop();
                    lane.discard_queue(connection, order, true, None);
                }
                LaneTarget::Block(_) => {}
                LaneTarget::Focus(session) => {
                    let focused_unavailable = saved_focus.as_ref().is_some_and(|(c, s, block)| {
                        *c == connection && s == session && block.as_ref().is_some_and(|b| unavailable.1.contains(b))
                    });
                    let addressed = |item: &Item| match item {
                        Item::Key(key) => match key.block() {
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
            let addressed = |item: &Item| matches!(item, Item::Key(key) if key.block().is_none());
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
            text_drop: false,
            guarded: false,
            finished: Some(receipt),
        })
    }

    /// A focus-routed key waiting behind a pane paste must keep that pane's address.
    pub fn paste_pending(&self, connection: u64, block: &str) -> bool {
        let state = self.shared.state.lock().unwrap();
        let Some(lane) = state.lanes.get(&LaneId::block(connection, block)) else { return false };
        matches!(lane.busy, Busy::TextDrop { .. } | Busy::Write { paste_end: Some(_), .. })
            || lane.queue.iter().rev().any(|item| {
                matches!(
                    item,
                    Item::ReservedPaste { .. } | Item::TextDrop { .. } | Item::Bytes { paste_end: Some(_), .. }
                )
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
        self.ordered_key(
            connection,
            session_id,
            focus_key_payload(session_id, key, prefix),
            physical,
            defer.then(KeyGate::default),
        )
    }

    /// Reserve the key's order now. Without a confirmed paste address the key is discarded.
    pub fn key_after_paste(
        &self,
        connection: u64,
        session_id: &str,
        target: PasteKeyTarget,
        key: Value,
        prefix: &[String],
        physical: Option<PhysicalKey>,
    ) -> (Option<DeferredFocusKey>, Option<KeyHold>) {
        let gate = KeyGate { paste: Some(target), ..Default::default() };
        self.ordered_key(connection, session_id, focus_key_payload(session_id, key, prefix), physical, Some(gate))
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
        self.ordered_key(connection, session_id, payload, physical, Some(KeyGate::default()))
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
        let ready = Arc::new(KeyGate::default());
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
        gate: Option<KeyGate>,
    ) -> (Option<DeferredFocusKey>, Option<KeyHold>) {
        let lane = LaneId::focus(connection, session_id);
        let (sent, mut submitted) = oneshot::channel();
        let ready = gate.map(Arc::new);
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
        ready: Option<Arc<KeyGate>>,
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
