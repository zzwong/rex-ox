//! A typed reading of a session's view, and the rule for when a view that
//! arrives replaces the one a client holds.
//!
//! The types borrow the server's JSON instead of copying it. Most of what
//! the clients draw is read straight from that JSON, and the server adds
//! fields from one revision to the next, so `raw` keeps all of it in reach.

use std::collections::HashMap;

use serde_json::Value;

pub mod refresh;

/// A session's view: `session.view`'s result, or the `view` in
/// `session.attach`'s, once unwrapped with `session::unwrap_view`.
#[derive(Clone, Copy, Debug)]
pub struct SessionView<'v>(&'v Value);

/// A block's position within one snapshot. Rebuild it when replacing that snapshot.
#[derive(Clone, Copy)]
pub struct BlockLocation(usize, usize, usize);

impl<'v> SessionView<'v> {
    pub fn of(view: &'v Value) -> Self {
        Self(view)
    }

    pub fn raw(self) -> &'v Value {
        self.0
    }

    pub fn session_id(self) -> Option<&'v str> {
        self.0["session_id"].as_str()
    }

    /// A view without a revision counts as revision 0.
    pub fn revision(self) -> u64 {
        self.0["revision"].as_u64().unwrap_or(0)
    }

    pub fn active_window_id(self) -> Option<&'v str> {
        self.0["active_window_id"].as_str()
    }

    pub fn active_window(self) -> Option<Window<'v>> {
        self.window(self.active_window_id()?)
    }

    pub fn windows(self) -> impl Iterator<Item = Window<'v>> {
        self.0["windows"].as_array().into_iter().flatten().map(Window)
    }

    /// Every block in every window, floating layers included.
    pub fn blocks(self) -> impl Iterator<Item = Block<'v>> {
        self.windows().flat_map(Window::blocks)
    }

    /// A position from this snapshot's window list, before display filtering or reordering.
    pub fn window_at(self, index: usize) -> Option<Window<'v>> {
        self.0["windows"].as_array()?.get(index).map(Window)
    }

    pub fn window(self, id: &str) -> Option<Window<'v>> {
        self.windows().find(|w| w.id() == Some(id))
    }

    pub fn block(self, id: &str) -> Option<Block<'v>> {
        self.blocks().find(|b| b.id() == Some(id))
    }

    pub fn indexed_blocks(self) -> impl Iterator<Item = (BlockLocation, Block<'v>)> {
        self.windows().enumerate().flat_map(|(tab, window)| {
            window.raw()["layers"].as_array().into_iter().flatten().enumerate().flat_map(move |(layer, raw)| {
                raw["blocks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(move |(block, raw)| (BlockLocation(tab, layer, block), Block(raw)))
            })
        })
    }

    pub fn block_at(self, BlockLocation(tab, layer, block): BlockLocation) -> Option<Block<'v>> {
        let tab = self.0["windows"].get(tab)?;
        let layer = tab["layers"].get(layer)?;
        layer["blocks"].get(block).map(Block)
    }

    /// The window that holds `block`.
    pub fn window_of(self, block: &str) -> Option<Window<'v>> {
        self.windows().find(|w| w.blocks().any(|b| b.id() == Some(block)))
    }

    /// Whether this view replaces the one a client holds of `session` at
    /// `revision`.
    ///
    /// A reply to a request made before a session switch can arrive after
    /// it, so a view of another session never does; one that doesn't say
    /// which session it shows is taken as the client's. Revisions only grow,
    /// so a lower one is stale. An equal one shows the same state, and is
    /// taken so that a client starting on a session, which holds revision 0,
    /// takes the first view whatever it says.
    ///
    /// The connection that read the view doesn't enter into it: a session's
    /// revision carries on across reconnects, and across a server restart
    /// that restores the session.
    pub fn supersedes(self, session: &str, revision: u64) -> bool {
        self.session_id().is_none_or(|id| id == session) && self.revision() >= revision
    }
}

/// One of a view's windows, which the clients show as tabs.
#[derive(Clone, Copy, Debug)]
pub struct Window<'v>(&'v Value);

impl<'v> Window<'v> {
    pub fn of(window: &'v Value) -> Self {
        Self(window)
    }

    pub fn raw(self) -> &'v Value {
        self.0
    }

    pub fn id(self) -> Option<&'v str> {
        self.0["window_id"].as_str()
    }

    pub fn focused_block_id(self) -> Option<&'v str> {
        self.0["focused_block_id"].as_str()
    }

    /// The tiled block that fills the window behind any floating layers.
    pub fn tiled_zoomed_block_id(self) -> Option<&'v str> {
        self.0["tiled_zoomed_block_id"].as_str()
    }

    /// The block that covers every layer, including a legacy single zoom.
    pub fn fullscreen_zoomed_block_id(self) -> Option<&'v str> {
        self.0["zoomed_block_id"].as_str().filter(|&id| Some(id) != self.tiled_zoomed_block_id())
    }

    pub fn tiled_layer(self) -> Option<&'v Value> {
        self.0["layers"].as_array()?.iter().find(|layer| layer["kind"] == "tiled")
    }

    pub fn block(self, id: &str) -> Option<Block<'v>> {
        self.blocks().find(|b| b.id() == Some(id))
    }

    /// The blocks of every layer, back to front.
    pub fn blocks(self) -> impl Iterator<Item = Block<'v>> {
        self.0["layers"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|l| l["blocks"].as_array().into_iter().flatten())
            .map(Block)
    }
}

pub fn first_leaf(node: &Value) -> Option<&str> {
    node["block_id"].as_str().or_else(|| {
        let split = node.get("split")?;
        first_leaf(&split["before"]).or_else(|| first_leaf(&split["after"]))
    })
}

pub fn last_leaf(node: &Value) -> Option<&str> {
    node["block_id"].as_str().or_else(|| {
        let split = node.get("split")?;
        last_leaf(&split["after"]).or_else(|| last_leaf(&split["before"]))
    })
}

pub struct SplitBalance<'v> {
    pub direction: &'static str,
    pub before: &'v str,
    pub after: &'v str,
    pub current: Option<f64>,
    pub ratio: f64,
}

/// The split targets and ratios that give each pane in a same-direction run equal space.
pub fn balance_splits(layout: &Value) -> Vec<SplitBalance<'_>> {
    let mut out = Vec::new();
    balance_node(layout, &mut out);
    out
}

fn balance_node<'v>(node: &'v Value, out: &mut Vec<SplitBalance<'v>>) {
    let split = &node["split"];
    if split.is_null() {
        return;
    }
    let direction = if split["direction"] == "vertical" { "vertical" } else { "horizontal" };
    let (before, after) = (&split["before"], &split["after"]);
    let (a, b) = (shares(before, direction), shares(after, direction));
    if let (Some(before), Some(after)) = (last_leaf(before), first_leaf(after)) {
        out.push(SplitBalance {
            direction,
            before,
            after,
            current: split["ratio"].as_f64(),
            ratio: f64::from(a) / f64::from(a + b),
        });
    }
    balance_node(before, out);
    balance_node(after, out);
}

/// A perpendicular split takes one share along this axis.
pub fn shares(node: &Value, direction: &str) -> u32 {
    let split = &node["split"];
    if split["direction"] != direction {
        return 1;
    }
    shares(&split["before"], direction) + shares(&split["after"], direction)
}

/// One of a window's blocks. A block of a flavor or creator this client
/// doesn't know is found by ID like any other.
#[derive(Clone, Copy, Debug)]
pub struct Block<'v>(&'v Value);

impl<'v> Block<'v> {
    pub fn raw(self) -> &'v Value {
        self.0
    }

    pub fn id(self) -> Option<&'v str> {
        self.0["block_id"].as_str()
    }

    /// The creator that made the block, such as `com.superlogical.terminal`.
    pub fn creator(self) -> Option<&'v str> {
        self.0["creator_name"].as_str()
    }

    pub fn flavor(self) -> Option<&'v str> {
        self.0["flavor"].as_str()
    }

    /// The session server's host record ID, if reported. Absence doesn't prove locality.
    pub fn host(self) -> Option<&'v str> {
        self.0["host"].as_str().filter(|id| !id.trim().is_empty())
    }

    /// The client that owns the block, if one does.
    pub fn owner(self) -> Option<&'v str> {
        self.0["owner"].as_str()
    }

    /// Why the block can't be used now, if the server says so (r42+).
    pub fn availability(self) -> Option<crate::availability::Availability> {
        crate::availability::Availability::of(self.0)
    }
}

/// The newest revision each session's `session_view_changed` events have
/// announced. A client switching sessions hears the new session's changes
/// before it holds that session's view, so the view the switch brings can
/// already be stale; this says when to read it again.
#[derive(Debug, Default)]
pub struct Announced(HashMap<String, u64>);

impl Announced {
    pub fn note(&mut self, session: &str, revision: u64) {
        let seen = self.0.entry(session.to_owned()).or_default();
        *seen = revision.max(*seen);
    }

    pub fn forget(&mut self, session: &str) {
        self.0.remove(session);
    }

    pub fn latest(&self, session: &str) -> Option<u64> {
        self.0.get(session).copied()
    }

    /// Whether a change after `revision` of `session` has been announced.
    pub fn newer_than(&self, session: &str, revision: u64) -> bool {
        self.latest(session).is_some_and(|seen| seen > revision)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn view() -> Value {
        json!({
            "revision": 7,
            "session_id": "s1",
            "active_window_id": "w2",
            "windows": [
                {"window_id": "w1", "layers": [{"kind": "tiled", "blocks": [
                    {"block_id": "a", "creator_name": "com.superlogical.terminal",
                     "flavor": "com.superlogical.terminal.shell", "owner": "client:me"}
                ]}]},
                {"window_id": "w2", "focused_block_id": "c", "layers": [
                    {"kind": "tiled", "blocks": [{"block_id": "b", "owner": null}, {"block_id": "c"}]},
                    {"kind": "floating", "blocks": [{"block_id": "f"}]}
                ]},
            ]
        })
    }

    #[test]
    fn reads_the_session_its_windows_and_their_blocks() {
        let v = view();
        let s = SessionView::of(&v);
        assert_eq!((s.session_id(), s.revision(), s.active_window_id()), (Some("s1"), 7, Some("w2")));
        assert_eq!(s.windows().filter_map(Window::id).collect::<Vec<_>>(), ["w1", "w2"]);
        assert_eq!(s.blocks().filter_map(Block::id).collect::<Vec<_>>(), ["a", "b", "c", "f"]);
        let w2 = s.active_window().unwrap();
        assert_eq!((w2.id(), w2.focused_block_id()), (Some("w2"), Some("c")));
        let a = s.block("a").unwrap();
        assert_eq!(a.creator(), Some("com.superlogical.terminal"));
        assert_eq!(a.flavor(), Some("com.superlogical.terminal.shell"));
        assert_eq!(a.owner(), Some("client:me"));
        assert_eq!(s.block("b").unwrap().owner(), None);
        assert_eq!(s.block("c").unwrap().owner(), None);
    }

    #[test]
    fn finds_blocks_and_windows_by_id() {
        let v = view();
        let s = SessionView::of(&v);
        assert_eq!(s.window("w1").and_then(Window::focused_block_id), None);
        assert_eq!(s.window_of("f").and_then(Window::id), Some("w2"));
        assert_eq!(s.window_of("a").and_then(Window::id), Some("w1"));
        assert!(s.block("f").is_some());
        assert!(s.window("w9").is_none() && s.block("z").is_none() && s.window_of("z").is_none());
    }

    #[test]
    fn a_view_with_no_windows_or_an_active_window_gone_finds_nothing() {
        let empty = json!({"active_window_id": null, "windows": []});
        let s = SessionView::of(&empty);
        assert!(s.active_window().is_none() && s.blocks().next().is_none());
        let dangling = json!({"active_window_id": "w9", "windows": [{"window_id": "w1"}]});
        let s = SessionView::of(&dangling);
        assert!(s.active_window().is_none());
        assert_eq!(s.window("w1").map(|w| w.blocks().count()), Some(0));
    }

    #[test]
    fn fields_and_flavors_it_does_not_know_stay_in_the_raw_view() {
        let v = json!({
            "revision": 3,
            "session_id": "s1",
            "theme": {"name": "dusk"},
            "windows": [{"window_id": "w1", "pinned": true, "layers": [
                {"kind": "sidecar", "blocks": [{
                    "block_id": "x", "creator_name": "com.example.notes",
                    "flavor": "com.example.notes.page", "owner": "client:other", "pages": 4
                }]}
            ]}]
        });
        let s = SessionView::of(&v);
        let x = s.block("x").unwrap();
        assert_eq!(
            (x.creator(), x.flavor(), x.owner()),
            (Some("com.example.notes"), Some("com.example.notes.page"), Some("client:other"))
        );
        assert_eq!(x.raw()["pages"], 4);
        assert_eq!(s.window_of("x").unwrap().raw()["pinned"], true);
        assert_eq!(s.raw()["theme"]["name"], "dusk");
        assert!(!crate::session::is_terminal(x.raw()));
        assert!(s.supersedes("s1", 3));
    }

    #[test]
    fn a_block_missing_its_fields_reads_as_none() {
        let v =
            json!({"windows": [{"window_id": "w1", "layers": [{"blocks": [{"block_id": 5, "owner": {"id": "c"}}]}]}]});
        let s = SessionView::of(&v);
        let b = s.blocks().next().unwrap();
        assert_eq!((b.id(), b.creator(), b.flavor(), b.owner()), (None, None, None, None));
        assert!(s.block("5").is_none());
    }

    #[test]
    fn pane_host_reads_only_nonblank_strings_and_preserves_the_id() {
        let absent = json!({"host_id":"host:beta", "owner":"host:beta"});
        assert_eq!(Block(&absent).host(), None);
        for host in [Value::Null, json!(false), json!(47), json!({"id":"host:beta"}), json!([]), json!(" \t\u{2003}")] {
            let row = json!({"host": host});
            assert_eq!(Block(&row).host(), None);
        }
        let row = json!({"host":" Opaque ID ", "host_id":"physical-host-id"});
        assert_eq!(Block(&row).host(), Some(" Opaque ID "));
    }

    #[test]
    fn a_newer_or_equal_revision_of_the_same_session_supersedes() {
        let v = json!({"session_id": "s1", "revision": 5});
        let s = SessionView::of(&v);
        assert!(s.supersedes("s1", 4));
        assert!(s.supersedes("s1", 5));
        assert!(!s.supersedes("s1", 6));
    }

    #[test]
    fn a_view_of_another_session_never_supersedes() {
        let v = json!({"session_id": "s2", "revision": 50});
        assert!(!SessionView::of(&v).supersedes("s1", 0));
    }

    #[test]
    fn a_view_that_names_no_session_is_taken_as_the_clients() {
        for v in [json!({"revision": 2}), json!({"session_id": null, "revision": 2})] {
            let s = SessionView::of(&v);
            assert!(s.supersedes("s1", 2));
            assert!(!s.supersedes("s1", 3));
        }
    }

    #[test]
    fn a_view_without_a_revision_counts_as_revision_zero() {
        let v = json!({"session_id": "s1"});
        let s = SessionView::of(&v);
        assert_eq!(s.revision(), 0);
        assert!(s.supersedes("s1", 0));
        assert!(!s.supersedes("s1", 1));
    }

    /// Attaching and switching start the client over at revision 0, so the
    /// new session's view is taken however low its revision is next to the
    /// session left.
    #[test]
    fn a_client_starting_on_a_session_takes_its_first_view() {
        let v = json!({"session_id": "s2", "revision": 1});
        let s = SessionView::of(&v);
        assert!(!s.supersedes("s1", 0));
        assert!(s.supersedes("s2", 0));
    }

    #[test]
    fn announced_revisions_say_when_a_view_is_stale() {
        let mut seen = Announced::default();
        assert!(!seen.newer_than("s1", 0));
        seen.note("s1", 7);
        seen.note("s1", 5);
        assert!(seen.newer_than("s1", 6));
        assert!(!seen.newer_than("s1", 7));
        assert!(!seen.newer_than("s2", 0), "one session's changes say nothing of another's");
        seen.forget("s1");
        assert!(!seen.newer_than("s1", 0));
    }
}
