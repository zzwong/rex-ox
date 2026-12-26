//! Server-reported block availability from Rex API r42, settled by the session view.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::Value;

use crate::view::SessionView;

/// The first revision whose servers report `availability`.
pub const REVISION: u64 = 42;

pub fn supports(revision: u64) -> bool {
    revision >= REVISION
}

/// Any `availability` object means unavailable, whatever its `state`; only `message` is shown.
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
    /// Reads a block row's `availability`; absent or `null` means available.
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

    /// The server's `message` as a sentence, or a generic one when none was sent.
    pub fn reason_sentence(&self) -> String {
        self.message.as_deref().map_or_else(|| NO_REASON.to_owned(), sentence)
    }

    /// Lines a pane shows below [`HEADING`], including the input note when it takes typing.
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

/// Turns a server message such as "the plugin crashed" into a sentence.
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
    /// The block is back; reading the view again also picks up changes that came with it.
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
    /// Negotiated revision of the connection this copy came from, kept across reconnects.
    revision: Option<(u64, u64)>,
    /// Last reported availability per block and the view revision it was reported against.
    blocks: HashMap<String, (Option<Availability>, u64)>,
}

impl Reported {
    fn scoped(&self, connection: u64, session: &str) -> bool {
        self.scope.as_ref().is_some_and(|s| s.connection == connection && s.session == session)
    }

    /// The negotiated revision for `connection`, if this copy was last settled on it.
    pub fn revision(&self, connection: u64) -> Option<u64> {
        self.revision.filter(|(c, _)| *c == connection).map(|(_, revision)| revision)
    }

    /// Settles a shown view, dropping reports for other scopes or older views.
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

    /// Notes a `block_availability_changed` payload if it matches the settled connection and session.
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

    /// A block's latest report on this connection and session, else the view's row.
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
        let reports = self.scoped(connection, session).then_some(&self.blocks);
        let mut seen = HashSet::new();
        view.blocks()
            .filter_map(|row| {
                let id = row.id()?;
                if let Some((reported, _)) = reports.and_then(|blocks| blocks.get(id)) {
                    return reported.as_ref().map(|_| id.to_owned());
                }
                // Match SessionView::block, which uses the first row for a repeated ID.
                (seen.insert(id) && row.availability().is_some()).then(|| id.to_owned())
            })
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
    fn unavailable_matches_individual_lookups_across_scopes_and_repeated_ids() {
        let rows = json!([shell(), {"block_id": "t", "availability": {}}, plugin(Some(crashed())),
            plugin(None), {"availability": {}}, {"block_id": "other"}]);
        let v = view(3, rows);
        let view = SessionView::of(&v);
        let mut r = Reported::default();
        r.settle(1, "s", view, 42);
        r.note(1, "s", view, &event("p", None), 42).unwrap();
        r.note(1, "s", view, &event("other", Some(crashed())), 42).unwrap();
        for (connection, session) in [(1, "s"), (2, "s"), (1, "elsewhere")] {
            let expected = ["t", "p", "other"]
                .into_iter()
                .filter(|id| r.current(connection, session, view, id).is_some())
                .map(str::to_owned)
                .collect();
            assert_eq!(r.unavailable(connection, session, view), expected);
        }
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
