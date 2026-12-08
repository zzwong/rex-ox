//! Command-free Program Resume observations from one host control connection.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::Value;
use tokio::sync::watch;

mod details;
pub use details::{Arguments, CommandKind, Details};
mod timestamp;

pub(crate) const MIN_REVISION: u64 = 24;
pub(crate) const METHOD: &str = "com.superlogical.terminal.program_resume_records";
pub(crate) const LOOKUP_REFUSAL: &str = "Open Program Resume from the workspace to look up arguments.";

/// Direct lookup names do not belong in general-purpose API completions.
pub fn is_details_method(method: &str) -> bool {
    let method = method.trim();
    method.eq_ignore_ascii_case(METHOD) || method.eq_ignore_ascii_case("program_resume_records")
}

/// Only the dedicated inspector may query records. The wrappers can return
/// private fields even when the negotiated revision omits them from direct replies.
pub fn is_details_request(method: &str, payload: &Value) -> bool {
    let method = method.trim();
    let field = if method.eq_ignore_ascii_case("block.method") {
        "method"
    } else if method.eq_ignore_ascii_case("client.action") {
        "action"
    } else {
        return is_details_method(method);
    };
    payload[field].as_str().is_some_and(is_details_method)
}
const MAX_RECORDS: usize = 8;
const MAX_NAME_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Report,
    Clear,
    Rejected,
    OwnerExited,
    RulesChanged,
    Detected,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    NotSupplied,
    Detected,
    Reported,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    ExtraArgument,
    WordExcepted,
    FlagsDiffer,
    FlagNotListed,
    NoRule,
    Wrapped,
    ProgramDiffers,
    FlagValue,
    DirNotAllowed,
    LaunchUnreadable,
    ConfigIncomplete,
    Other,
}

#[derive(Clone, Copy)]
enum RecordContext {
    Event(u64),
    Reply(u64),
}

impl RecordContext {
    fn source(self, field: Option<&Value>) -> Source {
        match field {
            Some(Value::String(source)) if source == "detected" => Source::Detected,
            Some(_) => Source::Other,
            // A source-less row at an older pin can be either a report or a
            // detection. In particular, a lookup cannot borrow event provenance.
            None if matches!(self, Self::Event(27..) | Self::Reply(27..)) => Source::Reported,
            None => Source::NotSupplied,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub program: Option<String>,
    pub source: Source,
    pub refusal: Option<Refusal>,
    /// Report or detection time, not a restart time or an ordering key.
    pub reported_at: Option<String>,
    /// The record the server would consider, not a restart outcome.
    pub chosen: bool,
    /// Whether server policy trusts the stored record, not a restart outcome.
    pub trusted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Unsupported,
    /// No snapshot has been seen on the live connection, or it was retired.
    Unknown,
    Empty {
        seq: u64,
        reason: Reason,
    },
    Present {
        seq: u64,
        reason: Reason,
        records: Vec<Record>,
    },
}

#[derive(Clone, Debug)]
struct Snapshot {
    reason: Reason,
    records: Vec<Record>,
}

impl Snapshot {
    fn decode(wire: &Value, revision: u64) -> Option<Self> {
        let reason = match wire.get("reason")?.as_str()? {
            "" => return None,
            "report" => Reason::Report,
            "clear" => Reason::Clear,
            "rejected" => Reason::Rejected,
            "owner_exited" => Reason::OwnerExited,
            "rules_changed" => Reason::RulesChanged,
            "detected" => Reason::Detected,
            _ => Reason::Other,
        };
        let records = wire.get("records")?.as_array()?;
        if records.len() > MAX_RECORDS {
            return None;
        }
        let records =
            records.iter().map(|wire| Record::decode(wire, RecordContext::Event(revision))).collect::<Option<_>>()?;
        Some(Self { reason, records })
    }

    fn state(&self, seq: u64) -> State {
        if self.records.is_empty() {
            State::Empty { seq, reason: self.reason }
        } else {
            State::Present { seq, reason: self.reason, records: self.records.clone() }
        }
    }
}

impl Record {
    fn decode(wire: &Value, context: RecordContext) -> Option<Self> {
        let fields = wire.as_object()?;
        let chosen = fields.get("chosen").map_or(Some(false), Value::as_bool)?;
        let program = match fields.get("program") {
            None => None,
            Some(value) => {
                let name = value.as_str()?;
                // A program may report an executable path. Only retain a bounded bare name.
                (!name.is_empty()
                    && name.len() <= MAX_NAME_BYTES
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)))
                .then(|| name.to_owned())
            }
        };
        let source = context.source(fields.get("source"));
        let refusal = fields.get("untrusted_reason").map(|value| match value.as_str() {
            Some("extra_argument") => Refusal::ExtraArgument,
            Some("word_excepted") => Refusal::WordExcepted,
            Some("flags_differ") => Refusal::FlagsDiffer,
            Some("flag_not_listed") => Refusal::FlagNotListed,
            Some("no_rule") => Refusal::NoRule,
            Some("wrapped") => Refusal::Wrapped,
            Some("program_differs") => Refusal::ProgramDiffers,
            Some("flag_value") => Refusal::FlagValue,
            Some("dir_not_allowed") => Refusal::DirNotAllowed,
            Some("launch_unreadable") => Refusal::LaunchUnreadable,
            Some("config_incomplete") => Refusal::ConfigIncomplete,
            _ => Refusal::Other,
        });
        let has_rule = fields.get("rule").and_then(Value::as_str).is_some_and(|rule| {
            rule.len() <= MAX_NAME_BYTES && !rule.trim().is_empty() && !rule.chars().any(char::is_control)
        });
        let trusted = fields.get("trusted").and_then(Value::as_bool) == Some(true) && has_rule && refusal.is_none();
        let reported_at = fields.get("reported_at").and_then(Value::as_str).and_then(timestamp::decode);
        Some(Self { program, source, chosen, trusted, refusal, reported_at })
    }
}

/// Read-only handle to one host's live observations. A different Control (even
/// for the same host) starts fresh; a cloned handle never survives retirement
/// with stale records. It holds no transport and can't send requests.
#[derive(Clone, Debug, Default)]
pub struct Model(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    projection: Mutex<Projection>,
    updates: watch::Sender<()>,
}

/// Revoked at control ingress, even if a closed target had no snapshot.
pub struct Inspection {
    pub update: Option<u64>,
    current: Arc<AtomicBool>,
}

impl Inspection {
    pub fn is_current(&self) -> bool {
        self.current.load(Ordering::Acquire)
    }
}

impl Model {
    pub fn inspect(&self, session: &str, block: &str) -> Inspection {
        let mut projection = self.0.projection.lock().unwrap();
        let Some(live) = projection.live.as_mut().filter(|live| live.revision >= MIN_REVISION) else {
            return Inspection { update: None, current: Arc::new(AtomicBool::new(false)) };
        };
        let update = live.sessions.get(session).and_then(|blocks| blocks.get(block)).map(|entry| entry.update);
        let current = Arc::new(AtomicBool::new(true));
        live.inspections.retain(|entry| entry.current.strong_count() > 0);
        live.inspections.push(ActiveInspection {
            session: session.to_owned(),
            block: block.to_owned(),
            current: Arc::downgrade(&current),
        });
        Inspection { update, current }
    }

    pub fn state(&self, session: &str, block: &str) -> State {
        self.observation(session, block).0
    }

    /// The stamp changes on every accepted replacement, including a clear.
    /// It is local to this model, and must be compared on the same connection.
    pub fn observation(&self, session: &str, block: &str) -> (State, Option<u64>) {
        let projection = self.0.projection.lock().unwrap();
        let Some(live) = &projection.live else { return (State::Unknown, None) };
        if live.revision < MIN_REVISION {
            return (State::Unsupported, None);
        }
        live.sessions
            .get(session)
            .and_then(|blocks| blocks.get(block))
            .map_or((State::Unknown, None), |entry| (entry.snapshot.state(entry.seq), Some(entry.update)))
    }

    /// A coalescing invalidation signal, with neither raw event data nor a
    /// separate queue to keep in sync with the projection.
    pub fn updates(&self) -> watch::Receiver<()> {
        self.0.updates.subscribe()
    }

    pub(crate) fn details_refused(&self, generation: u64) -> bool {
        self.0
            .projection
            .lock()
            .unwrap()
            .live
            .as_ref()
            .is_some_and(|live| live.generation == generation && live.details_refused)
    }

    pub(crate) fn refuse_details(&self, generation: u64) {
        let mut projection = self.0.projection.lock().unwrap();
        if let Some(live) = projection.live.as_mut().filter(|live| live.generation == generation) {
            live.details_refused = true;
        }
    }

    pub(crate) fn connect(&self, generation: u64, revision: u64) {
        let mut projection = self.0.projection.lock().unwrap();
        if !projection.retired {
            projection.live = Some(Live {
                generation,
                revision,
                details_refused: false,
                last_seq: None,
                update: 0,
                sessions: HashMap::new(),
                inspections: Vec::new(),
            });
        }
    }

    pub(crate) fn disconnect(&self) {
        self.0.projection.lock().unwrap().live = None;
        self.0.updates.send_replace(());
    }

    pub(crate) fn retire(&self) {
        let mut projection = self.0.projection.lock().unwrap();
        projection.live = None;
        projection.retired = true;
        self.0.updates.send_replace(());
    }

    /// Returns true for Program Resume events, including malformed or
    /// unsupported ones. Their raw payload never enters the generic event queue.
    pub(crate) fn observe(&self, generation: u64, seq: Option<u64>, event: &Value) -> bool {
        let fields = &event["payload"];
        let (session, change) = match event["type"].as_str() {
            Some("session_destroyed") => (fields["session_id"].as_str(), Change::SessionDestroyed),
            Some("event_dropped")
                if fields["event_type"] == "block_event"
                    && fields["creator_name"] == "com.superlogical.terminal"
                    && fields["block_event_name"] == "program_resume_changed" =>
            {
                // The detailed read is reserved for deliberate inspection.
                (fields["session_id"].as_str(), Change::InvalidateBlock(fields["block_id"].as_str()))
            }
            Some("session_event") => {
                let session = fields["session_id"].as_str();
                let inner = &fields["event"];
                let block = &inner["payload"];
                let change = match inner["type"].as_str() {
                    Some("block_closed") => Change::InvalidateBlock(block["block_id"].as_str()),
                    Some("block_event") if block["name"] == "program_resume_changed" => {
                        match block["creator_name"].as_str() {
                            Some("com.superlogical.terminal") => {
                                self.apply(generation, seq, session, Change::Snapshot(block));
                            }
                            Some(other) if !other.is_empty() => return false,
                            // Don't forward raw data from an invalid terminal event.
                            _ => {}
                        }
                        return true;
                    }
                    _ => return false,
                };
                (session, change)
            }
            _ => return false,
        };
        self.apply(generation, seq, session, change);
        false
    }

    fn apply(&self, generation: u64, seq: Option<u64>, session: Option<&str>, change: Change<'_>) {
        let (Some(seq), Some(session)) = (seq.filter(|seq| *seq != 0), session.filter(|id| valid_id(id, "session:")))
        else {
            return;
        };
        let mut projection = self.0.projection.lock().unwrap();
        let Some(live) = &mut projection.live else { return };
        if generation != live.generation
            || live.revision < MIN_REVISION
            || live.last_seq.is_some_and(|last| seq <= last)
        {
            return;
        }
        match change {
            Change::Snapshot(event) => {
                let Some(block) = event["block_id"].as_str().filter(|id| valid_id(id, "block:")) else { return };
                // A report for this block may be newer than a reply that is
                // in flight, whether or not its own snapshot decodes: the
                // reply must not answer for a state the event has moved past.
                live.invalidate(session, Some(block));
                if let Some(snapshot) = Snapshot::decode(&event["payload"], live.revision) {
                    live.update += 1;
                    let entry = Entry { seq, update: live.update, snapshot };
                    live.sessions.entry(session.to_owned()).or_default().insert(block.to_owned(), entry);
                } else {
                    live.remove_block(session, block);
                }
            }
            Change::InvalidateBlock(block) => {
                let Some(block) = block.filter(|id| valid_id(id, "block:")) else { return };
                live.invalidate(session, Some(block));
                live.remove_block(session, block);
            }
            Change::SessionDestroyed => {
                live.invalidate(session, None);
                live.sessions.remove(session);
            }
        }
        // Control events are ordered per socket. The high-water mark also
        // rejects older snapshots after a close, without retaining tombstones.
        live.last_seq = Some(seq);
        self.0.updates.send_replace(());
    }
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|uuid| {
        uuid.len() == 36
            && uuid.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
    })
}

enum Change<'a> {
    Snapshot(&'a Value),
    InvalidateBlock(Option<&'a str>),
    SessionDestroyed,
}

#[derive(Debug, Default)]
struct Projection {
    live: Option<Live>,
    retired: bool,
}

#[derive(Debug)]
struct Live {
    generation: u64,
    revision: u64,
    details_refused: bool,
    last_seq: Option<u64>,
    update: u64,
    sessions: HashMap<String, HashMap<String, Entry>>,
    inspections: Vec<ActiveInspection>,
}

impl Live {
    fn remove_block(&mut self, session: &str, block: &str) {
        if let Some(blocks) = self.sessions.get_mut(session) {
            blocks.remove(block);
            if blocks.is_empty() {
                self.sessions.remove(session);
            }
        }
    }

    fn invalidate(&mut self, session: &str, block: Option<&str>) {
        self.inspections.retain(|entry| {
            let Some(current) = entry.current.upgrade() else { return false };
            if entry.session == session && block.is_none_or(|block| entry.block == block) {
                current.store(false, Ordering::Release);
                false
            } else {
                true
            }
        });
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        for entry in &self.inspections {
            if let Some(current) = entry.current.upgrade() {
                current.store(false, Ordering::Release);
            }
        }
    }
}

#[derive(Debug)]
struct ActiveInspection {
    session: String,
    block: String,
    current: Weak<AtomicBool>,
}

#[derive(Debug)]
struct Entry {
    seq: u64,
    update: u64,
    snapshot: Snapshot,
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn stable_r31_fixture() -> Value {
    serde_json::from_str(include_str!("../tests/fixtures/program_resume/stable-1.0.1-r31.json")).unwrap()
}

#[cfg(test)]
mod tests;
