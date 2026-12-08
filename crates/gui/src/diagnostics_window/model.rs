//! Pure state for the Rex Diagnostics window: its pages, the Server page's
//! facts, and the API console's call log. Kept free of GPUI so each rule can
//! be tested without a window.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rex_core::{control, server};
use serde_json::Value;

use crate::{glyphs::Glyph, settings_window::model::format_server_uptime};

pub(super) const PRIVATE_DETAILS_REFUSAL: &str =
    "Program Resume lookups return private data and can't be sent from here.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Binary,
    Server,
    Api,
}

impl Page {
    pub const ALL: [Self; 3] = [Self::Binary, Self::Server, Self::Api];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Binary => "Rex Binary",
            Self::Server => "Rex Server",
            Self::Api => "Rex API",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::Server => "server",
            Self::Api => "api",
        }
    }

    pub const fn icon_bg(self) -> u32 {
        match self {
            Self::Binary => 0x64748b,
            Self::Server => 0xe05d44,
            Self::Api => 0x3b82f6,
        }
    }

    pub const fn glyph(self) -> Glyph {
        match self {
            Self::Binary => Glyph::Terminal,
            Self::Server => Glyph::Server,
            Self::Api => Glyph::Command,
        }
    }

    #[cfg(test)]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        Self::ALL.into_iter().find(|p| p.slug() == text || p.label().to_ascii_lowercase().replace(' ', "-") == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceId {
    pub window: u64,
    pub entity: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectionId {
    pub control: u64,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Disconnected,
    Connecting,
    Reconnecting,
    Connected(ConnectionId),
}

impl Link {
    fn connection(self) -> Option<ConnectionId> {
        match self {
            Self::Connected(connection) => Some(connection),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub id: WorkspaceId,
    pub destination_epoch: u64,
    pub label: String,
    pub endpoint: String,
    pub link: Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptDestination {
    pub workspace: WorkspaceId,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReceiptTicket {
    pub destination: ReceiptDestination,
    pub generation: u64,
}

impl Target {
    pub(super) fn receipt_destination(&self) -> ReceiptDestination {
        ReceiptDestination { workspace: self.id, epoch: self.destination_epoch }
    }

    fn same_destination(&self, other: &Self) -> bool {
        self.id.window == other.id.window
            && self.destination_epoch == other.destination_epoch
            && (self.endpoint == other.endpoint || server::same_server(&self.endpoint, &other.endpoint))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetChange {
    Unchanged,
    Transport,
    Destination,
}

/// A reply or rendered control belongs to one selection, not just a socket:
/// selecting A again doesn't make a request from the first visit current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub workspace: WorkspaceId,
    pub connection: ConnectionId,
    generation: u64,
}

/// Several calls can use the same ticket; only the current call can finish itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CallId(u64);

struct PendingCall {
    id: CallId,
    method: String,
    started: Instant,
}

#[derive(Default)]
pub(crate) struct Selection {
    pub target: Option<Target>,
    pub log: CallLog,
    generation: u64,
    receipt_generation: u64,
    next_call: u64,
    pending: Option<PendingCall>,
}

impl Selection {
    pub fn select(&mut self, next: Option<Target>) -> TargetChange {
        let change = match (&self.target, &next) {
            (Some(old), Some(new)) if old.same_destination(new) => {
                if old.id == new.id && old.link == new.link {
                    TargetChange::Unchanged
                } else {
                    TargetChange::Transport
                }
            }
            (None, None) => TargetChange::Unchanged,
            _ => TargetChange::Destination,
        };
        if self.target.as_ref().map(Target::receipt_destination) != next.as_ref().map(Target::receipt_destination) {
            self.receipt_generation += 1;
        }
        self.target = next;
        if change == TargetChange::Unchanged {
            return change;
        }
        self.generation += 1;
        let pending = self.pending.take();
        if change == TargetChange::Destination {
            self.log.clear();
        } else if let Some(call) = pending {
            self.log.unanswered(&call.method, SystemTime::now(), call.started.elapsed(), NoReply::Dropped);
        }
        change
    }

    pub fn refresh(&mut self, open: &[Target]) -> TargetChange {
        // The choice belongs to the native window. A replacement workspace
        // keeps that choice, but still invalidates its previous connection.
        let next = self.target.as_ref().and_then(|old| open.iter().find(|t| t.id.window == old.id.window)).cloned();
        self.select(next)
    }

    pub(super) fn receipt_ticket(&self) -> Option<ReceiptTicket> {
        Some(ReceiptTicket {
            destination: self.target.as_ref()?.receipt_destination(),
            generation: self.receipt_generation,
        })
    }

    pub fn ticket(&self) -> Option<Ticket> {
        let target = self.target.as_ref()?;
        Some(Ticket { workspace: target.id, connection: target.link.connection()?, generation: self.generation })
    }

    pub fn accepts(&self, ticket: Ticket, live: &Target) -> bool {
        self.ticket() == Some(ticket)
            && live.id == ticket.workspace
            && live.link.connection() == Some(ticket.connection)
            && self.target.as_ref().is_some_and(|selected| selected.same_destination(live))
    }

    pub fn pending_call(&self) -> Option<CallId> {
        self.pending.as_ref().map(|call| call.id)
    }

    pub fn start_call(&mut self, ticket: Ticket, method: &str, started: Instant) -> Option<CallId> {
        if self.pending.is_some() || self.ticket() != Some(ticket) {
            return None;
        }
        let id = CallId(self.next_call);
        self.next_call += 1;
        self.pending = Some(PendingCall { id, method: method.to_owned(), started });
        Some(id)
    }

    pub fn finish_call(&mut self, id: CallId, result: anyhow::Result<Value>) {
        let Some(PendingCall { method, started, .. }) = self.pending.take_if(|call| call.id == id) else { return };
        let at = SystemTime::now();
        let elapsed = started.elapsed();
        match result {
            Ok(mut reply) => {
                omit_pairing_status(&method, &mut reply);
                self.log.reply(&method, at, elapsed, &reply);
            }
            Err(err) if control::is_unanswered(&err) => self.log.unanswered(&method, at, elapsed, NoReply::Deadline),
            Err(err) if control::is_outcome_unknown(&err) => {
                self.log.unanswered(&method, at, elapsed, NoReply::Dropped)
            }
            Err(err) => self.log.failed_call(&method, at, elapsed, &err),
        }
    }
}

fn call_error_message(error: &anyhow::Error) -> String {
    use control::RpcKind;
    if let Some(error) = error.downcast_ref::<control::RequestTooLarge>() {
        return error.to_string();
    }
    match control::rpc_error_kind(error) {
        Some(RpcKind::InvalidRequest) => "Rex rejected the request. Check the arguments and try again.",
        Some(RpcKind::PermissionDenied) => {
            "Rex didn't allow the request. Check your access or connect directly to the server."
        }
        Some(RpcKind::Refused) => "The other client declined the request. Check with the person using it.",
        Some(RpcKind::NotFound) => "Rex couldn't find the requested item. Check that it still exists.",
        Some(RpcKind::Unavailable) => "This request isn't available. Choose a different request or update Rex.",
        Some(RpcKind::Conflict) => {
            "Rex couldn't make the change in the current state. Check the workspace before trying again."
        }
        Some(RpcKind::TooLarge) => "Rex couldn't handle that much data. Ask for less data or send a smaller change.",
        Some(RpcKind::TimedOut) => {
            "Rex ran out of time. Some changes may have happened. Check the workspace before trying again."
        }
        Some(RpcKind::Other) => "Rex couldn't complete the request. Check the workspace before trying again.",
        None => "Couldn't send the request. Check that the workspace is still connected.",
    }
    .to_owned()
}

fn call_error_details(method: &str, error: &anyhow::Error) -> Option<String> {
    let (code, status, message) = control::rpc_error_details(error)?;
    // Status can carry pairing data. An unstructured error may echo it
    // without the field names we can strip from a successful reply.
    let message = if matches!(method, "server.status" | "session.bootstrap")
        || manages_device_pairing(method)
        || message.to_ascii_lowercase().contains("pairing")
        || message.contains("://")
    {
        "[redacted]"
    } else {
        message
    };
    let detail = serde_json::json!({"code": code, "status": status, "message": message});
    serde_json::to_string_pretty(&detail).ok()
}

// The history is also the source for the selectable reply text.
fn omit_pairing_status(method: &str, reply: &mut Value) {
    let status = match method {
        "server.status" => reply.as_object_mut(),
        "session.bootstrap" => reply.get_mut("server_status").and_then(Value::as_object_mut),
        _ => None,
    };
    if let Some(status) = status {
        status.remove("pairing");
    }
}

/// What the Server page shows after reading the server. Every field is
/// optional so a server that answers some calls and not others still reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerFacts {
    pub version: Option<String>,
    pub commit: Option<String>,
    pub platform: Option<String>,
    /// When the server started, as an RFC 3339 timestamp.
    pub started_at: Option<String>,
    pub offered_min: Option<u64>,
    pub offered_max: Option<u64>,
    pub clients: Option<usize>,
    pub sessions: Option<u64>,
    /// Why the last read failed, cleared by a successful one.
    pub error: Option<String>,
}

impl ServerFacts {
    pub fn uptime(&self, now: SystemTime) -> String {
        self.started_at.as_deref().map_or_else(|| "Unknown".to_owned(), |start| format_server_uptime(start, now))
    }

    /// The revisions the server offers, as `r9–r24`, or `r24` when its range
    /// is one revision.
    pub fn offered(&self) -> String {
        match (self.offered_min, self.offered_max) {
            (Some(min), Some(max)) if min < max => format!("r{min}–r{max}"),
            (_, Some(max)) if max > 0 => format!("r{max}"),
            _ => "Unknown".to_owned(),
        }
    }

    pub fn client_count(&self) -> String {
        self.clients.map_or_else(|| "Unknown".to_owned(), |n| n.to_string())
    }

    pub fn version_label(&self) -> String {
        self.version.clone().unwrap_or_else(|| "Unknown".to_owned())
    }
}

/// A payload as the console sends it: blank means no payload at all, which
/// the API keeps distinct from an empty object.
pub fn parse_payload(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|err| format!("Invalid JSON: {err}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Reply,
    Error,
    Unanswered,
}

impl Outcome {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Reply => "Replied",
            Self::Error => "Failed",
            Self::Unanswered => "Unanswered",
        }
    }
}

enum NoReply {
    Deadline,
    Dropped,
}

/// One finished call. The pending call is not listed until its outcome is known
/// or the console can no longer wait for its reply.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub at: SystemTime,
    pub method: String,
    pub elapsed: Duration,
    pub outcome: Outcome,
    /// The pretty-printed reply or a plain-language summary.
    pub text: String,
    pub details: Option<String>,
}

impl Call {
    /// The time of day the call finished, in UTC. Tests pin it, and the log
    /// says so in its caption, so a machine's time zone doesn't change it.
    pub fn time(&self) -> String {
        utc_time_of_day(self.at)
    }

    pub fn elapsed_label(&self) -> String {
        let ms = self.elapsed.as_millis();
        if ms < 1_000 { format!("{ms} ms") } else { format!("{:.2} s", self.elapsed.as_secs_f64()) }
    }
}

/// A Markdown fenced block that renders `text` as code. The fence is longer
/// than any run of backticks in the text, so a reply that contains backticks
/// stays inside the block.
pub fn fenced_code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}json\n{text}\n{fence}")
}

/// `HH:MM:SS` for a `SystemTime`, in UTC. A time before the epoch reads as
/// midnight rather than wrapping.
fn utc_time_of_day(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let day = secs % 86_400;
    format!("{:02}:{:02}:{:02}", day / 3_600, day / 60 % 60, day % 60)
}

/// The console's call log, newest first. It keeps the most recent entries so
/// a long session can't grow the window without bound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallLog {
    pub calls: Vec<Call>,
}

impl CallLog {
    pub const LIMIT: usize = 100;

    fn push(&mut self, call: Call) {
        self.calls.insert(0, call);
        self.calls.truncate(Self::LIMIT);
    }

    pub fn reply(&mut self, method: &str, at: SystemTime, elapsed: Duration, reply: &Value) {
        let text = serde_json::to_string_pretty(reply).unwrap_or_else(|_| reply.to_string());
        self.push(Call { at, method: method.to_owned(), elapsed, outcome: Outcome::Reply, text, details: None });
    }

    pub fn error(&mut self, method: &str, at: SystemTime, elapsed: Duration, message: impl Into<String>) {
        self.push(Call {
            at,
            method: method.to_owned(),
            elapsed,
            outcome: Outcome::Error,
            text: message.into(),
            details: None,
        });
    }

    fn failed_call(&mut self, method: &str, at: SystemTime, elapsed: Duration, error: &anyhow::Error) {
        self.push(Call {
            at,
            method: method.to_owned(),
            elapsed,
            outcome: Outcome::Error,
            text: call_error_message(error),
            details: call_error_details(method, error),
        });
    }

    fn unanswered(&mut self, method: &str, at: SystemTime, elapsed: Duration, reason: NoReply) {
        let text = match reason {
            NoReply::Deadline => "No reply before the deadline. It is not sent again.",
            NoReply::Dropped => "Outcome unknown: the connection dropped before a reply. It is not sent again.",
        };
        self.push(Call {
            at,
            method: method.to_owned(),
            elapsed,
            outcome: Outcome::Unanswered,
            text: text.to_owned(),
            details: None,
        });
    }

    pub fn clear(&mut self) {
        self.calls.clear();
    }
}

pub(super) fn manages_device_pairing(method: &str) -> bool {
    method.starts_with("server.pairing.")
}

/// The console's methods from `help.all`, sorted and free of duplicates.
/// The catalog can include restricted methods even on an older negotiated revision.
pub fn method_names(help: &Value) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for method in help["methods"].as_array().into_iter().flatten() {
        if let Some(name) = method["name"].as_str() {
            names.push(name.to_owned());
        }
    }
    for creator in help["block_types"].as_array().into_iter().flatten() {
        for method in creator["methods"].as_array().into_iter().flatten() {
            let name = method["invoke"]["method"].as_str().or_else(|| method["name"].as_str());
            if let Some(name) = name {
                names.push(name.to_owned());
            }
        }
    }
    names.retain(|name| !manages_device_pairing(name) && !rex_core::program_resume::is_details_method(name));
    names.sort();
    names.dedup();
    names
}

/// The method names to offer under a typed query: those that start with it
/// first, then those that contain it, in the list's order.
pub fn completions<'a>(query: &str, methods: &'a [String], limit: usize) -> Vec<&'a str> {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for method in methods {
        let lower = method.to_ascii_lowercase();
        if lower.starts_with(&query) {
            starts.push(method.as_str());
        } else if lower.contains(&query) {
            contains.push(method.as_str());
        }
        if starts.len() >= limit {
            break;
        }
    }
    starts.extend(contains);
    starts.truncate(limit);
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(window: u64, entity: u64, control: u64, epoch: u64) -> Target {
        Target {
            id: WorkspaceId { window, entity },
            destination_epoch: 0,
            label: "Same label".to_owned(),
            endpoint: "unix:///fixture/rex.sock".to_owned(),
            link: Link::Connected(ConnectionId { control, epoch }),
        }
    }

    #[::core::prelude::v1::test]
    fn selecting_a_again_does_not_accept_replies_from_the_first_selection() {
        let (a, b) = (target(1, 11, 1, 1), target(2, 22, 1, 1));
        let mut selection = Selection::default();
        assert_eq!(selection.select(Some(a.clone())), TargetChange::Destination);
        let first_a = selection.ticket().unwrap();
        assert_eq!(selection.select(Some(b.clone())), TargetChange::Destination);
        let b_ticket = selection.ticket().unwrap();
        assert!(!selection.accepts(first_a, &b));
        assert_eq!(selection.select(Some(a.clone())), TargetChange::Destination);
        assert_eq!(selection.select(Some(a.clone())), TargetChange::Unchanged);
        assert!(!selection.accepts(first_a, &a));
        assert!(!selection.accepts(b_ticket, &a));
        assert!(selection.accepts(selection.ticket().unwrap(), &a));
    }

    #[::core::prelude::v1::test]
    fn selection_follows_the_native_window_but_does_not_fall_back_on_close() {
        let a = target(1, 11, 1, 1);
        let other = target(2, 22, 1, 1);
        let replacement = Target { endpoint: "/fixture/rex.sock".to_owned(), ..target(1, 33, 1, 1) };
        let mut selection = Selection::default();
        selection.select(Some(a));
        let old = selection.ticket().unwrap();
        assert!(!selection.accepts(old, &replacement));
        assert_eq!(selection.refresh(&[other.clone(), replacement.clone()]), TargetChange::Transport);
        assert_eq!(selection.target.as_ref(), Some(&replacement));
        assert!(!selection.accepts(old, &replacement));
        assert!(selection.accepts(selection.ticket().unwrap(), &replacement));
        assert_eq!(selection.refresh(std::slice::from_ref(&other)), TargetChange::Destination);
        assert!(selection.ticket().is_none());
        assert!(selection.target.is_none());
        assert_eq!(selection.refresh(&[other]), TargetChange::Unchanged);
    }

    #[::core::prelude::v1::test]
    fn receipt_ticket_survives_transport_changes_but_not_a_new_root() {
        let mut selection = Selection::default();
        let a = target(1, 11, 1, 1);
        selection.select(Some(a.clone()));
        let receipt = selection.receipt_ticket().unwrap();
        selection.select(Some(Target { link: Link::Reconnecting, ..a.clone() }));
        assert_eq!(selection.receipt_ticket(), Some(receipt));
        assert!(selection.ticket().is_none());
        selection.select(Some(target(1, 11, 1, 2)));
        assert_eq!(selection.receipt_ticket(), Some(receipt));
        selection.select(Some(target(1, 22, 1, 2)));
        assert_ne!(selection.receipt_ticket(), Some(receipt));
    }

    #[::core::prelude::v1::test]
    fn live_handshake_is_checked_even_before_the_next_refresh() {
        let a = target(1, 11, 1, 1);
        let reconnecting = Target { link: Link::Reconnecting, ..a.clone() };
        let reconnected = target(1, 11, 1, 2);
        let new_control = target(1, 11, 2, 1);
        let mut selection = Selection::default();
        selection.select(Some(a.clone()));
        let old = selection.ticket().unwrap();
        for live in [&reconnecting, &reconnected, &new_control] {
            assert!(!selection.accepts(old, live));
        }
        assert_eq!(selection.refresh(&[reconnecting]), TargetChange::Transport);
        assert!(selection.ticket().is_none());
        assert_eq!(selection.target.as_ref().map(|t| t.id), Some(a.id));
        assert_eq!(selection.refresh(std::slice::from_ref(&reconnected)), TargetChange::Transport);
        assert!(selection.accepts(selection.ticket().unwrap(), &reconnected));
    }

    #[::core::prelude::v1::test]
    fn a_transport_change_records_one_interruption_and_keeps_the_log() {
        let a = target(1, 11, 1, 1);
        let reconnecting = Target { link: Link::Reconnecting, ..a.clone() };
        let new_epoch = target(1, 11, 1, 2);
        let new_control = target(1, 11, 2, 1);
        let new_workspace = target(1, 22, 1, 1);
        for next in [&reconnecting, &new_epoch, &new_control, &new_workspace] {
            let mut selection = Selection::default();
            selection.select(Some(a.clone()));
            let ticket = selection.ticket().unwrap();
            let completed = selection.start_call(ticket, "server.version", Instant::now()).unwrap();
            selection.finish_call(completed, Ok(serde_json::json!({"version": "test"})));
            let existing = selection.log.calls[0].clone();
            let interrupted = selection.start_call(ticket, "client.action", Instant::now()).unwrap();

            assert_eq!(selection.refresh(std::slice::from_ref(next)), TargetChange::Transport);
            assert_eq!(selection.pending_call(), None);
            assert_eq!(selection.log.calls.len(), 2);
            assert_eq!(selection.log.calls[1], existing);
            let call = &selection.log.calls[0];
            assert_eq!(call.method, "client.action");
            assert_eq!(call.outcome, Outcome::Unanswered);
            assert_eq!(call.text, "Outcome unknown: the connection dropped before a reply. It is not sent again.");

            let live = if selection.ticket().is_none() { &new_epoch } else { next };
            selection.refresh(std::slice::from_ref(live));
            assert!(!selection.accepts(ticket, live));
            let new = selection.start_call(selection.ticket().unwrap(), "session.list", Instant::now()).unwrap();
            selection.finish_call(interrupted, Ok(Value::Null));
            assert_eq!(selection.pending_call(), Some(new));
            assert_eq!(selection.log.calls.len(), 2);
            selection.finish_call(new, Ok(Value::Null));
            assert_eq!(selection.log.calls.len(), 3);
            assert_eq!(selection.log.calls[0].method, "session.list");
        }
    }

    #[::core::prelude::v1::test]
    fn a_destination_change_discards_the_log_and_pending_call() {
        let a = target(1, 11, 1, 1);
        let other_window = target(2, 22, 1, 1);
        let other_endpoint = Target { endpoint: "unix:///fixture/other.sock".to_owned(), ..a.clone() };
        // The picker may have been hidden during A → B → A in this window.
        let returned_to_a = Target { destination_epoch: 2, ..target(1, 33, 1, 1) };
        for next in [None, Some(other_window), Some(other_endpoint), Some(returned_to_a)] {
            let mut selection = Selection::default();
            selection.select(Some(a.clone()));
            let ticket = selection.ticket().unwrap();
            if let Some(live) = &next {
                assert!(!selection.accepts(ticket, live));
            }
            selection.log.error("older call", UNIX_EPOCH, Duration::ZERO, "test error");
            let pending = selection.start_call(ticket, "client.action", Instant::now()).unwrap();

            let change = match next {
                Some(live) if live.id.window != a.id.window => selection.select(Some(live)),
                Some(live) => selection.refresh(&[live]),
                None => selection.refresh(&[]),
            };
            assert_eq!(change, TargetChange::Destination);
            assert_eq!(selection.pending_call(), None);
            assert!(selection.log.calls.is_empty());
            selection.finish_call(pending, Ok(Value::Null));
            assert!(selection.log.calls.is_empty());
        }
    }

    #[::core::prelude::v1::test]
    fn pages_read_in_the_macs_order() {
        assert_eq!(Page::ALL.map(Page::label), ["Rex Binary", "Rex Server", "Rex API"]);
        assert_eq!(Page::parse("Rex API"), Some(Page::Api));
        assert_eq!(Page::parse("rex-server"), Some(Page::Server));
        assert_eq!(Page::parse("gpu"), None);
        // The Mac opens the window on its Server page.
        assert_eq!(Page::Server, Page::ALL[1]);
    }

    #[::core::prelude::v1::test]
    fn blank_payload_is_not_an_empty_object() {
        assert_eq!(parse_payload("  \n"), Ok(Value::Null));
        assert_eq!(parse_payload("{}"), Ok(serde_json::json!({})));
        assert_eq!(parse_payload(r#"{"session_id": "s1"}"#), Ok(serde_json::json!({"session_id": "s1"})));
        let err = parse_payload("{nope").unwrap_err();
        assert!(err.starts_with("Invalid JSON:"), "{err}");
    }

    #[::core::prelude::v1::test]
    fn a_reply_with_backticks_stays_in_its_code_block() {
        assert_eq!(fenced_code("{\n  \"a\": 1\n}"), "```json\n{\n  \"a\": 1\n}\n```");
        assert!(fenced_code("a```b").starts_with("````json\n"));
        assert!(fenced_code("a```b").ends_with("\n````"));
    }

    #[::core::prelude::v1::test]
    fn a_reply_is_logged_pretty_printed() {
        let mut log = CallLog::default();
        let at = UNIX_EPOCH + Duration::from_secs(3_661);
        log.reply("session.list", at, Duration::from_millis(42), &serde_json::json!({"sessions": []}));
        let call = &log.calls[0];
        assert_eq!(call.method, "session.list");
        assert_eq!(call.outcome, Outcome::Reply);
        assert_eq!(call.time(), "01:01:01");
        assert_eq!(call.elapsed_label(), "42 ms");
        assert_eq!(call.text, "{\n  \"sessions\": []\n}");
    }

    #[::core::prelude::v1::test]
    fn console_history_omits_pairing_but_keeps_other_reply_fields() {
        use serde_json::json;

        let pairing = json!({
            "state": "on",
            "link": "synthetic-link",
            "request": {"code": "987654", "name": "Synthetic Device", "device_id": "synthetic-device"},
            "devices": [{"id": "synthetic-device", "name": "Synthetic Device"}]
        });
        let mut selection = Selection::default();
        selection.select(Some(target(1, 11, 1, 1)));
        let ticket = selection.ticket().unwrap();
        for (method, public, private) in [
            ("server.status", json!({"session_count": 1}), json!({"session_count": 1, "pairing": pairing})),
            (
                "session.bootstrap",
                json!({"sessions": [], "server_status": {"session_count": 1}}),
                json!({"sessions": [], "server_status": {"session_count": 1, "pairing": pairing}}),
            ),
            ("server.status", json!({"session_count": 0}), json!({"session_count": 0})),
            ("session.bootstrap", json!({"sessions": []}), json!({"sessions": []})),
            ("session.bootstrap", json!({"server_status": null}), json!({"server_status": null})),
            ("server.status", json!(null), json!(null)),
            ("fixture.other", json!({"pairing": "unrelated"}), json!({"pairing": "unrelated"})),
        ] {
            let call = selection.start_call(ticket, method, Instant::now()).unwrap();
            selection.finish_call(call, Ok(private));
            let entry = &selection.log.calls[0];
            assert_eq!(entry.outcome, Outcome::Reply);
            assert_eq!(serde_json::from_str::<Value>(&entry.text).unwrap(), public, "{method}");
        }
    }

    #[::core::prelude::v1::test]
    fn an_error_and_an_unanswered_call_read_apart() {
        let mut selection = Selection::default();
        selection.select(Some(target(1, 11, 1, 1)));
        let ticket = selection.ticket().unwrap();
        let call = selection.start_call(ticket, "nope.method", Instant::now()).unwrap();
        selection.finish_call(call, Err(anyhow::anyhow!("not_found: no such method")));
        let timed_out = selection.start_call(ticket, "client.action", Instant::now()).unwrap();
        selection.finish_call(call, Ok(Value::Null));
        assert_eq!(selection.pending_call(), Some(timed_out));
        selection.finish_call(timed_out, Err(control::Unanswered { waited: Duration::from_secs(15) }.into()));
        assert_eq!(selection.log.calls.len(), 2);
        assert_eq!(selection.log.calls[1].outcome, Outcome::Error);
        assert_eq!(
            selection.log.calls[1].text,
            "Couldn't send the request. Check that the workspace is still connected."
        );
        assert_eq!(selection.log.calls[0].outcome, Outcome::Unanswered);
        assert_eq!(selection.log.calls[0].text, "No reply before the deadline. It is not sent again.");
        assert!(selection.log.calls.iter().all(|entry| entry.details.is_none()));
        selection.log.clear();
        assert!(selection.log.calls.is_empty());
    }

    #[tokio::test]
    async fn received_refusal_keeps_diagnostic_details_beside_the_summary() {
        use crate::workspace::tests::connect_test_peer;
        use futures::{SinkExt, StreamExt};
        use serde_json::json;
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
        let mut selection = Selection::default();
        selection.select(Some(target(1, 11, 1, 1)));
        let ticket = selection.ticket().unwrap();
        for (method, code, status, message, expected_message, summary) in [
            (
                "com.superlogical.terminal.ports",
                "bad_request",
                Some(400),
                "missing block_id",
                "missing block_id",
                "Rex rejected the request. Check the arguments and try again.",
            ),
            (
                "client.action",
                "internal",
                Some(403),
                "action requires a direct client",
                "action requires a direct client",
                "Rex didn't allow the request. Check your access or connect directly to the server.",
            ),
            (
                "server.status",
                "internal",
                None,
                "couldn't verify 987654",
                "[redacted]",
                "Rex couldn't complete the request. Check the workspace before trying again.",
            ),
            (
                "fixture.method",
                "forbidden",
                Some(403),
                "unexpected https://example.invalid/invite?token=synthetic",
                "[redacted]",
                "Rex didn't allow the request. Check your access or connect directly to the server.",
            ),
            (
                "fixture.method",
                "bad_request",
                Some(400),
                "Pairing code 987654 expired",
                "[redacted]",
                "Rex rejected the request. Check the arguments and try again.",
            ),
        ] {
            let call = selection.start_call(ticket, method, Instant::now()).unwrap();
            let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(ctl.call(method, json!({})), async {
                    let request: Value =
                        serde_json::from_str(peer.next().await.unwrap().unwrap().into_text().unwrap().as_str())
                            .unwrap();
                    let mut error = json!({"code": code, "message": message});
                    if let Some(status) = status {
                        error["status"] = json!(status);
                    }
                    let response = json!({"type":"response", "seq":1, "id":request["id"], "error":error});
                    peer.send(Message::text(response.to_string())).await.unwrap();
                })
            })
            .await
            .unwrap();
            selection.finish_call(call, result);
            let entry = &selection.log.calls[0];
            assert_eq!(entry.outcome, Outcome::Error);
            assert_eq!(entry.text, summary);
            assert_eq!(
                serde_json::from_str::<Value>(entry.details.as_deref().unwrap()).unwrap(),
                json!({"code":code, "status":status, "message":expected_message})
            );
        }
        let history = format!("{:?}", selection.log);
        assert!(!history.contains("987654") && !history.contains("token=synthetic"));
    }

    #[::core::prelude::v1::test]
    fn the_log_keeps_the_newest_calls() {
        let mut log = CallLog::default();
        for i in 0..(CallLog::LIMIT + 5) {
            log.error(&format!("m{i}"), UNIX_EPOCH, Duration::ZERO, "x");
        }
        assert_eq!(log.calls.len(), CallLog::LIMIT);
        assert_eq!(log.calls[0].method, format!("m{}", CallLog::LIMIT + 4));
        assert_eq!(log.calls[CallLog::LIMIT - 1].method, "m5");
    }

    #[::core::prelude::v1::test]
    fn methods_come_from_the_top_level_and_block_lists() {
        let help = serde_json::json!({
            "methods": [{"name": "session.list"}, {"name": "server.version"}],
            "block_types": [{"methods": [
                {"name": "write", "invoke": {"method": "com.superlogical.terminal.write"}}
            ]}]
        });
        assert_eq!(method_names(&help), ["com.superlogical.terminal.write", "server.version", "session.list"]);
        assert!(method_names(&serde_json::json!({})).is_empty());
    }

    #[::core::prelude::v1::test]
    fn the_catalog_cannot_offer_device_pairing() {
        let help = serde_json::json!({"methods": [
            {"name": "server.pairing.open"},
            {"name": "server.pairing.confirm"},
            {"name": "server.pairing.reject"},
            {"name": "server.pairing.close"},
            {"name": "server.pairing.remove"},
            {"name": "server.status"},
            {"name": "session.bootstrap"}
        ]});
        let methods = method_names(&help);
        assert!(completions("pairing", &methods, 8).is_empty());
        assert_eq!(completions("server.", &methods, 8), ["server.status"]);
        assert_eq!(completions("session.", &methods, 8), ["session.bootstrap"]);
    }

    #[::core::prelude::v1::test]
    fn the_catalog_cannot_offer_private_details_but_keeps_wrappers_and_unrelated_names() {
        let help = serde_json::json!({
            "methods": [
                {"name": "program_resume_records"},
                {"name": "com.superlogical.terminal.program_resume_records"},
                {"name": " PROGRAM_RESUME_RECORDS "},
                {"name": " COM.SUPERLOGICAL.TERMINAL.PROGRAM_RESUME_RECORDS "},
                {"name": "block.method"},
                {"name": "client.action"},
                {"name": "custom.program_resume_records_summary"}
            ],
            "block_types": [{"methods": [
                {"name": "program_resume_records"},
                {"name": "details", "invoke": {"method": "com.superlogical.terminal.program_resume_records"}},
                {"name": "details", "invoke": {"method": " PROGRAM_RESUME_RECORDS "}},
                {"name": "read", "invoke": {"method": "com.superlogical.terminal.read"}}
            ]}]
        });
        let methods = method_names(&help);
        assert_eq!(
            methods,
            [
                "block.method",
                "client.action",
                "com.superlogical.terminal.read",
                "custom.program_resume_records_summary"
            ]
        );
        assert_eq!(completions("program_resume", &methods, 8), ["custom.program_resume_records_summary"]);
        assert_eq!(completions("block.", &methods, 8), ["block.method"]);
        assert_eq!(completions("client.", &methods, 8), ["client.action"]);
    }

    #[::core::prelude::v1::test]
    fn completions_put_prefix_matches_first() {
        let methods: Vec<String> =
            ["session.list", "session.view", "client.list", "server.version"].map(str::to_owned).to_vec();
        assert_eq!(completions("list", &methods, 8), ["session.list", "client.list"]);
        assert_eq!(completions("session.", &methods, 1), ["session.list"]);
        assert!(completions("", &methods, 8).is_empty());
        assert!(completions("gpu", &methods, 8).is_empty());
    }

    #[::core::prelude::v1::test]
    fn server_facts_read_without_a_server() {
        let facts = ServerFacts::default();
        assert_eq!(facts.uptime(SystemTime::UNIX_EPOCH), "Unknown");
        assert_eq!(facts.offered(), "Unknown");
        assert_eq!(facts.client_count(), "Unknown");
        assert_eq!(facts.version_label(), "Unknown");
    }

    #[::core::prelude::v1::test]
    fn server_facts_show_the_offered_range_and_uptime() {
        let facts = ServerFacts {
            offered_min: Some(0),
            offered_max: Some(24),
            started_at: Some("1970-01-01T00:00:00Z".to_owned()),
            clients: Some(3),
            ..ServerFacts::default()
        };
        assert_eq!(facts.offered(), "r0–r24");
        assert_eq!(facts.client_count(), "3");
        assert_eq!(facts.uptime(UNIX_EPOCH + Duration::from_secs(90)), "Running for 1m");
        let one = ServerFacts { offered_min: Some(24), offered_max: Some(24), ..facts };
        assert_eq!(one.offered(), "r24");
    }
}
