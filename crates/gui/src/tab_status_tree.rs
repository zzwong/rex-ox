//! The Program Status tree built from each pane's records.

use std::collections::HashMap;

use rex_core::program::status::{Status, strongest};

use crate::activity::{Record, State, Terminal};

pub(crate) struct PaneTree<'a> {
    pub(crate) root: Option<&'a Record>,
    /// Includes every record, even when idle children are hidden.
    pub(crate) status: Status,
    pub(crate) children: Vec<Child<'a>>,
}

pub(crate) struct Child<'a> {
    /// Counts levels below the root without adding levels for missing records.
    pub(crate) depth: usize,
    pub(crate) app: Option<&'a str>,
    pub(crate) title: &'a str,
    pub(crate) record: &'a Record,
}

pub(crate) fn pane(terminal: &Terminal, include_idle: bool) -> Option<PaneTree<'_>> {
    let records = &terminal.records;
    let mut by_parent = HashMap::<&str, Vec<_>>::new();
    // In reverse ID order, descendants can make their ancestors visible before we visit them.
    for (id, record) in records.iter().rev().filter(|(id, _)| !id.is_empty()) {
        let id = id.as_str();
        if !include_idle && record.state == State::Idle && !by_parent.contains_key(id) {
            continue;
        }
        let mut prefix = id;
        let parent = loop {
            let Some((candidate, _)) = prefix.rsplit_once('/') else { break "" };
            if records.contains_key(candidate) {
                break candidate;
            }
            prefix = candidate;
        };
        by_parent.entry(parent).or_default().push((id, record));
    }
    let has_children = by_parent.contains_key("");
    let root = records.get("").filter(|record| include_idle || record.state != State::Idle || has_children);
    if root.is_none() && !has_children {
        return None;
    }
    let status = strongest(records.values().map(|record| Status { state: record.state, progress: record.progress }));

    // The stack restores full ID order among siblings.
    let branch = |parent, depth, app| {
        by_parent.get(parent).into_iter().flatten().map(move |&(id, record)| (id, record, depth, app))
    };
    let mut pending: Vec<_> = branch("", 1, root.and_then(|record| record.reported_app.as_deref())).collect();
    let mut children = Vec::new();
    while let Some((id, record, depth, inherited_app)) = pending.pop() {
        let app = record.reported_app.as_deref().or(inherited_app);
        let title = record.title.as_deref().unwrap_or_else(|| id.rsplit_once('/').map_or(id, |(_, last)| last));
        children.push(Child { depth, app, title, record });
        pending.extend(branch(id, depth + 1, app));
    }
    Some(PaneTree { root, status, children })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::activity::Activity;

    fn terminal(records: Value) -> Terminal {
        let mut activity = Activity::default();
        activity.load("fixture", "pane", &json!({"records": records}));
        activity.terminals.remove("pane").unwrap()
    }

    #[test]
    fn walks_preorder_with_full_id_sibling_order_and_no_missing_levels() {
        let terminal = terminal(json!([
            {"id": "build-check", "state": "working"},
            {"id": "build/worker", "state": "working", "title": "Compile"},
            {"id": "other/missing/task", "state": "working"},
            {"id": "build", "state": "working"},
            {"id": "build/unreported/zebra/leaf", "state": "working"},
            {"id": "build/unreported/zebra", "state": "working"}
        ]));
        let tree = pane(&terminal, false).unwrap();
        assert!(tree.root.is_none());
        assert_eq!(
            tree.children.iter().map(|child| (child.depth, child.title)).collect::<Vec<_>>(),
            [(1, "build"), (2, "zebra"), (3, "leaf"), (2, "Compile"), (1, "build-check"), (1, "task")],
        );
        assert!(std::ptr::eq(tree.children[2].record, &terminal.records["build/unreported/zebra/leaf"]));
    }

    #[test]
    fn inherits_the_nearest_app_without_leaking_across_branches() {
        let terminal = terminal(json!([
            {"state": "working", "app": "parent-app"},
            {"id": "build", "state": "working", "app": "build-app"},
            {"id": "build/missing/group", "state": "working"},
            {"id": "build/missing/group/worker", "state": "working", "app": "worker-app"},
            {"id": "build/missing/group/worker/task", "state": "working"},
            {"id": "docs", "state": "working", "effective_app": "previous-parent-app"}
        ]));
        let tree = pane(&terminal, false).unwrap();
        assert!(std::ptr::eq(tree.root.unwrap(), &terminal.records[""]));
        assert_eq!(
            tree.children.iter().map(|child| child.app).collect::<Vec<_>>(),
            [Some("build-app"), Some("build-app"), Some("worker-app"), Some("worker-app"), Some("parent-app")],
        );
    }

    #[test]
    fn idle_filter_keeps_only_idle_ancestors_of_visible_records() {
        let terminal = terminal(json!([
            {"state": "idle", "app": "root-app"},
            {"id": "group", "state": "idle", "app": "group-app"},
            {"id": "group/missing/sub", "state": "idle"},
            {"id": "group/missing/sub/worker", "state": "working"},
            {"id": "group/missing/sub/worker/task", "state": "working"},
            {"id": "group/missing/sub/worker/quiet", "state": "idle"},
            {"id": "group-check", "state": "done"},
            {"id": "quiet", "state": "idle"}
        ]));
        let visible = pane(&terminal, false).unwrap();
        assert_eq!(visible.root.unwrap().state, State::Idle);
        assert_eq!(
            visible.children.iter().map(|child| (child.depth, child.title, child.app)).collect::<Vec<_>>(),
            [
                (1, "group", Some("group-app")),
                (2, "sub", Some("group-app")),
                (3, "worker", Some("group-app")),
                (4, "task", Some("group-app")),
                (1, "group-check", Some("root-app")),
            ],
        );
        let all = pane(&terminal, true).unwrap();
        assert_eq!(all.status, visible.status);
        assert_eq!(
            all.children.iter().map(|child| (child.depth, child.title)).collect::<Vec<_>>(),
            [(1, "group"), (2, "sub"), (3, "worker"), (4, "quiet"), (4, "task"), (1, "group-check"), (1, "quiet")],
        );
    }

    #[test]
    fn aggregates_by_urgency_then_slowest_progress() {
        let terminal = terminal(json!([
            {"state": "error", "progress": 5},
            {"id": "worker-a", "state": "blocked", "progress": 60},
            {"id": "worker-b", "state": "blocked", "progress": 40},
            {"id": "worker-c", "state": "blocked"}
        ]));
        let tree = pane(&terminal, false).unwrap();
        assert_eq!(tree.status, Status { state: State::Blocked, progress: Some(40) });
    }

    #[test]
    fn keeps_a_non_idle_root_without_visible_children() {
        let terminal = terminal(json!([{"state": "done"}, {"id": "quiet", "state": "idle"}]));
        let tree = pane(&terminal, false).unwrap();
        assert_eq!(tree.root.unwrap().state, State::Done);
        assert_eq!(tree.status, Status { state: State::Done, progress: None });
        assert!(tree.children.is_empty());
    }

    #[test]
    fn returns_no_tree_for_idle_only_panes_unless_idle_is_included() {
        for records in [
            json!([{"state": "idle"}]),
            json!([{"state": "idle"}, {"id": "quiet", "state": "idle"}]),
            json!([{"id": "quiet", "state": "idle"}]),
        ] {
            let terminal = terminal(records);
            assert!(pane(&terminal, false).is_none());
            let all = pane(&terminal, true).unwrap();
            assert_eq!(all.root.is_some(), terminal.records.contains_key(""));
            assert_eq!(all.children.len() + usize::from(all.root.is_some()), terminal.records.len());
            assert_eq!(all.status, Status::default());
        }
    }

    #[test]
    fn returns_no_tree_without_records_even_when_idle_is_included() {
        let terminal = terminal(json!([]));
        assert!(pane(&terminal, false).is_none());
        assert!(pane(&terminal, true).is_none());
    }
}
