//! Whether a block can be used right now.
//!
//! From Rex API r42 a server keeps a block in its layout while the program
//! that provides it starts, crashes or recovers. The block row then carries
//! an `availability` object, and a `block_availability_changed` session
//! event says when that changes: with `availability` when the block goes
//! down, without it when the block is back. Older servers send neither, so
//! every block reads as available.
//!
//! The session view is the authority. An event changes what a client shows
//! at once, and the next view of the session settles it. Events count only
//! for the connection and session they arrived on.

use std::collections::{BTreeSet, HashMap};

use serde_json::Value;

use crate::view::SessionView;

/// The first revision whose servers report `availability`.
pub const REVISION: u64 = 42;

/// Why a block can't be used. Any `availability` object means the block is
/// unavailable, whatever its `state` says: `unavailable`, `starting`, or a
/// word this client has never seen. Its reason codes are open-ended, so
/// only the server's `message` is shown to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    pub state: Option<String>,
    pub reason: Option<String>,
    pub message: Option<String>,
    /// When the server will try to bring the block back by itself.
    pub retry_at: Option<String>,
}

pub const HEADING: &str = "Pane unavailable";
const NO_REASON: &str = "Rex did not say why.";
const RETRYING: &str = "Rex will try again on its own.";
const INPUT_DISCARDED: &str = "Typing here is discarded until the pane is back.";

impl Availability {
    /// Reads a block row's `availability`. Absent or `null` means the block
    /// is available.
    pub fn of(row: &Value) -> Option<Self> {
        Self::from_field(row.get("availability")?)
    }

    fn from_field(field: &Value) -> Option<Self> {
        if field.is_null() {
            return None;
        }
        let text = |name: &str| field[name].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self {
            state: text("state"),
            reason: text("reason"),
            message: text("message"),
            retry_at: text("retry_at"),
        })
    }

    /// The server's message as a sentence, or a generic one when it sent
    /// none.
    pub fn reason_sentence(&self) -> String {
        self.message.as_deref().map_or_else(|| NO_REASON.to_owned(), sentence)
    }

    /// What a pane shows below [`HEADING`], one sentence per line. A pane
    /// that takes typing also says what happens to it.
    pub fn details(&self, takes_input: bool) -> Vec<String> {
        let mut lines = vec![self.reason_sentence()];
        if self.retry_at.is_some() {
            lines.push(RETRYING.to_owned());
        }
        if takes_input {
            lines.push(INPUT_DISCARDED.to_owned());
        }
        lines
    }

    /// The pane's accessible description: the heading and the reason.
    pub fn description(&self) -> String {
        format!("{HEADING}. {}", self.reason_sentence())
    }
}

/// Capitalizes the first letter and ends with a full stop, so a server
/// message such as "the plugin crashed" reads as a sentence.
fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let mut out: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    out.push_str(chars.as_str());
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// What a `block_availability_changed` event did to the client's copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Unavailable(String),
    /// The block is back. The client reads the session view again, so the
    /// block's row and anything that changed with it are read again.
    Recovered(String),
}

/// The connection and session a client's copy belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    connection: u64,
    session: String,
}

/// Availability reported by events and not yet settled by a view.
#[derive(Debug, Default)]
pub struct Reported {
    scope: Option<Scope>,
    /// The revision negotiated for the connection this copy came from, kept
    /// so the card does not depend on the live control while a reconnect runs.
    revision: Option<(u64, u64)>,
    /// Each block's last reported availability and the revision of the view
    /// held when the event arrived. A view newer than that settles it.
    blocks: HashMap<String, (Option<Availability>, u64)>,
}

impl Reported {
    fn scoped(&self, connection: u64, session: &str) -> bool {
        self.scope.as_ref().is_some_and(|s| s.connection == connection && s.session == session)
    }

    /// The negotiated revision kept for `connection`, if it is the one this
    /// copy was last settled on.
    pub fn revision(&self, connection: u64) -> Option<u64> {
        self.revision.filter(|(c, _)| *c == connection).map(|(_, revision)| revision)
    }

    /// Takes a view the client has just shown. Reports from another
    /// connection or session are dropped, and those older than `view`
    /// give way to it.
    pub fn settle(&mut self, connection: u64, session: &str, view: SessionView<'_>, revision: u64) {
        self.revision = Some((connection, revision));
        if !self.scoped(connection, session) {
            self.scope = Some(Scope { connection, session: session.to_owned() });
            self.blocks.clear();
        }
        let revision = view.revision();
        self.blocks.retain(|_, (_, at)| *at >= revision);
    }

    /// Drops everything. For a connection that ended or a session left.
    pub fn clear(&mut self) {
        self.scope = None;
        self.revision = None;
        self.blocks.clear();
    }

    pub fn forget(&mut self, block: &str) {
        self.blocks.remove(block);
    }

    /// Notes a `block_availability_changed` event's payload. `view` is the
    /// view the client holds. An event from another connection or session
    /// than the one `view` was settled for changes nothing.
    pub fn note(
        &mut self,
        connection: u64,
        session: &str,
        view: SessionView<'_>,
        payload: &Value,
        revision: u64,
    ) -> Option<Change> {
        if !self.scoped(connection, session) {
            return None;
        }
        self.revision = Some((connection, revision));
        let block = payload["block_id"].as_str()?;
        let availability = payload.get("availability").and_then(Availability::from_field);
        let change = match availability {
            Some(_) => Change::Unavailable(block.to_owned()),
            None => Change::Recovered(block.to_owned()),
        };
        self.blocks.insert(block.to_owned(), (availability, view.revision()));
        Some(change)
    }

    /// The block's availability as the client should show it: the latest
    /// report on this connection and session, or else the view's row.
    pub fn current(&self, connection: u64, session: &str, view: SessionView<'_>, block: &str) -> Option<Availability> {
        if self.scoped(connection, session)
            && let Some((reported, _)) = self.blocks.get(block)
        {
            return reported.clone();
        }
        view.block(block).and_then(|b| b.availability())
    }

    /// Every block in `view` that is unavailable now.
    pub fn unavailable(&self, connection: u64, session: &str, view: SessionView<'_>) -> BTreeSet<String> {
        view.blocks()
            .filter_map(|b| b.id())
            .filter(|id| self.current(connection, session, view, id).is_some())
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn view(revision: u64, rows: Value) -> Value {
        json!({"session_id": "s", "revision": revision, "windows": [
            {"window_id": "w", "layers": [{"kind": "tiled", "blocks": rows}]}
        ]})
    }

    fn plugin(availability: Option<Value>) -> Value {
        let mut row = json!({"block_id": "p", "creator_name": "example.lab", "flavor": "example.lab.pane"});
        if let Some(a) = availability {
            row["availability"] = a;
        }
        row
    }

    fn shell() -> Value {
        json!({"block_id": "t", "flavor": "com.superlogical.terminal.shell"})
    }

    fn crashed() -> Value {
        json!({"state": "unavailable", "reason": "plugin_crashed", "message": "the plugin crashed",
               "retry_at": "2026-12-17T15:01:48.742922594-05:00"})
    }

    fn event(block: &str, availability: Option<Value>) -> Value {
        let mut payload = json!({"block_id": block});
        if let Some(a) = availability {
            payload["availability"] = a;
        }
        payload
    }

    #[test]
    fn a_block_that_starts_unavailable_reads_so_from_the_view() {
        let v = view(3, json!([plugin(Some(crashed())), shell()]));
        let mut r = Reported::default();
        r.settle(1, "s", SessionView::of(&v), 47);
        let a = r.current(1, "s", SessionView::of(&v), "p").unwrap();
        assert_eq!(a.state.as_deref(), Some("unavailable"));
        assert_eq!(a.reason.as_deref(), Some("plugin_crashed"));
        assert_eq!(a.details(false), ["The plugin crashed.", "Rex will try again on its own."]);
        assert_eq!(a.description(), "Pane unavailable. The plugin crashed.");
        assert!(r.current(1, "s", SessionView::of(&v), "t").is_none());
        assert_eq!(r.unavailable(1, "s", SessionView::of(&v)), BTreeSet::from(["p".to_owned()]));
    }

    #[test]
    fn an_unfamiliar_or_empty_state_is_unavailable_and_never_shows_the_code_alone() {
        for field in [
            json!({"state": "hibernating", "reason": "moon_phase"}),
            json!({"state": "starting", "reason": "restoring", "message": "the block's creator is restoring it"}),
            json!({}),
            json!("down"),
        ] {
            let v = view(1, json!([plugin(Some(field.clone()))]));
            let a = Availability::of(SessionView::of(&v).block("p").unwrap().raw()).expect("unavailable");
            let shown = a.details(true).join(" ");
            assert!(!shown.contains("moon_phase") && !shown.contains('_'), "{shown}");
            assert!(shown.ends_with("Typing here is discarded until the pane is back."), "{shown}");
        }
        let a = Availability::of(&plugin(Some(json!({"state": "hibernating"})))).unwrap();
        assert_eq!(a.details(false), ["Rex did not say why."]);
        assert_eq!(
            Availability::of(&plugin(Some(json!({"message": "the block's creator is restoring it"}))))
                .unwrap()
                .reason_sentence(),
            "The block's creator is restoring it."
        );
    }

    #[test]
    fn a_server_below_r42_sends_no_field_and_every_block_is_available() {
        for row in [plugin(None), plugin(Some(Value::Null)), shell()] {
            assert_eq!(Availability::of(&row), None);
        }
        let v = view(2, json!([plugin(None), shell()]));
        let mut r = Reported::default();
        r.settle(1, "s", SessionView::of(&v), 41);
        assert_eq!(r.revision(1), Some(41));
        assert!(r.unavailable(1, "s", SessionView::of(&v)).is_empty());
    }

    #[test]
    fn an_event_shows_at_once_and_the_next_view_settles_it() {
        let held = view(4, json!([plugin(None), shell()]));
        let mut r = Reported::default();
        r.settle(1, "s", SessionView::of(&held), 47);
        let change = r.note(1, "s", SessionView::of(&held), &event("p", Some(crashed())), 47);
        assert_eq!(change, Some(Change::Unavailable("p".into())));
        assert!(r.current(1, "s", SessionView::of(&held), "p").is_some());
        // A view read before the failure, at the same revision, does not undo it.
        r.settle(1, "s", SessionView::of(&held), 47);
        assert!(r.current(1, "s", SessionView::of(&held), "p").is_some());
        // The newer view is the authority, even where it disagrees.
        let newer = view(5, json!([plugin(None), shell()]));
        r.settle(1, "s", SessionView::of(&newer), 47);
        assert!(r.current(1, "s", SessionView::of(&newer), "p").is_none());
    }

    #[test]
    fn recovery_shows_at_once_and_asks_for_the_row_again() {
        let held = view(6, json!([plugin(Some(crashed()))]));
        let mut r = Reported::default();
        r.settle(1, "s", SessionView::of(&held), 47);
        assert_eq!(r.note(1, "s", SessionView::of(&held), &event("p", None), 47), Some(Change::Recovered("p".into())));
        assert!(r.current(1, "s", SessionView::of(&held), "p").is_none());
        assert!(r.unavailable(1, "s", SessionView::of(&held)).is_empty());
    }

    #[test]
    fn a_late_event_from_another_connection_or_session_changes_nothing() {
        let held = view(2, json!([plugin(None)]));
        let mut r = Reported::default();
        r.settle(2, "s", SessionView::of(&held), 47);
        assert_eq!(r.note(1, "s", SessionView::of(&held), &event("p", Some(crashed())), 47), None);
        assert_eq!(r.note(2, "other", SessionView::of(&held), &event("p", Some(crashed())), 47), None);
        assert!(r.current(2, "s", SessionView::of(&held), "p").is_none());
        // Reports on a replaced connection are dropped with it.
        r.note(2, "s", SessionView::of(&held), &event("p", Some(crashed())), 47);
        r.settle(3, "s", SessionView::of(&held), 47);
        assert!(r.current(3, "s", SessionView::of(&held), "p").is_none());
        r.note(3, "s", SessionView::of(&held), &event("p", Some(crashed())), 47);
        r.clear();
        assert_eq!(r.note(3, "s", SessionView::of(&held), &event("p", Some(crashed())), 47), None);
    }

    #[test]
    fn a_removed_block_is_no_longer_unavailable() {
        let held = view(2, json!([plugin(None), shell()]));
        let mut r = Reported::default();
        r.settle(1, "s", SessionView::of(&held), 47);
        r.note(1, "s", SessionView::of(&held), &event("p", Some(crashed())), 47);
        r.forget("p");
        assert!(r.unavailable(1, "s", SessionView::of(&held)).is_empty());
        let without = view(3, json!([shell()]));
        r.note(1, "s", SessionView::of(&held), &event("p", Some(crashed())), 47);
        r.settle(1, "s", SessionView::of(&without), 47);
        assert!(r.unavailable(1, "s", SessionView::of(&without)).is_empty());
    }

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(sentence("the plugin crashed"), "The plugin crashed.");
        assert_eq!(sentence("Already done."), "Already done.");
        assert_eq!(sentence("ça marche"), "Ça marche.");
    }
}
