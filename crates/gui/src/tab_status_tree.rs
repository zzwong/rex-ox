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
    /// Counts existing ancestors below the root, even when they are hidden.
    pub(crate) depth: usize,
    pub(crate) app: Option<&'a str>,
    pub(crate) title: &'a str,
    pub(crate) record: &'a Record,
}

pub(crate) fn panes<'a>(
    terminals: impl IntoIterator<Item = &'a Terminal>,
    include_idle: bool,
) -> impl Iterator<Item = PaneTree<'a>> {
    terminals.into_iter().map(move |terminal| pane(terminal, include_idle))
}

fn pane(terminal: &Terminal, include_idle: bool) -> PaneTree<'_> {
    let records = &terminal.records;
    let root = records.get("");
    let status = strongest(records.values().map(|record| Status { state: record.state, progress: record.progress }));

    let mut by_parent = HashMap::<&str, Vec<_>>::new();
    for (id, record) in records.iter().filter(|(id, _)| !id.is_empty()) {
        let mut prefix = id.as_str();
        let parent = loop {
            let Some((candidate, _)) = prefix.rsplit_once('/') else { break "" };
            if records.contains_key(candidate) {
                break candidate;
            }
            prefix = candidate;
        };
        by_parent.entry(parent).or_default().push((id.as_str(), record));
    }

    // A record's descendants need not be contiguous in full ID order.
    let branch = |parent, depth, app| {
        by_parent.get(parent).into_iter().flatten().rev().map(move |&(id, record)| (id, record, depth, app))
    };
    let mut pending: Vec<_> = branch("", 1, root.and_then(|record| record.reported_app.as_deref())).collect();
    let mut children = Vec::new();
    while let Some((id, record, depth, inherited_app)) = pending.pop() {
        let app = record.reported_app.as_deref().or(inherited_app);
        let visible = include_idle || record.state != State::Idle;
        if visible {
            let title = record.title.as_deref().unwrap_or_else(|| id.rsplit_once('/').map_or(id, |(_, last)| last));
            children.push(Child { depth, app, title, record });
        }
        pending.extend(branch(id, depth + 1, app));
    }
    PaneTree { root, status, children }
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
        let tree = panes([&terminal], false).next().unwrap();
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
        let tree = panes([&terminal], false).next().unwrap();
        assert!(std::ptr::eq(tree.root.unwrap(), &terminal.records[""]));
        assert_eq!(
            tree.children.iter().map(|child| child.app).collect::<Vec<_>>(),
            [Some("build-app"), Some("build-app"), Some("worker-app"), Some("worker-app"), Some("parent-app")],
        );
    }

    #[test]
    fn idle_filter_keeps_the_root_and_does_not_change_depth_or_inheritance() {
        let terminal = terminal(json!([
            {"state": "idle", "app": "root-app"},
            {"id": "group", "state": "idle", "app": "group-app"},
            {"id": "group/sub", "state": "idle"},
            {"id": "group/sub/worker", "state": "working"},
            {"id": "group/sub/worker/task", "state": "working"},
            {"id": "group-check", "state": "done"},
            {"id": "quiet", "state": "idle"}
        ]));
        let visible = panes([&terminal], false).next().unwrap();
        assert_eq!(visible.root.unwrap().state, State::Idle);
        assert_eq!(
            visible.children.iter().map(|child| (child.depth, child.title, child.app)).collect::<Vec<_>>(),
            [(3, "worker", Some("group-app")), (4, "task", Some("group-app")), (1, "group-check", Some("root-app"))],
        );
        let all = panes([&terminal], true).next().unwrap();
        assert_eq!(all.status, visible.status);
        assert_eq!(
            all.children.iter().map(|child| (child.depth, child.title)).collect::<Vec<_>>(),
            [(1, "group"), (2, "sub"), (3, "worker"), (4, "task"), (1, "group-check"), (1, "quiet")],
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
        let tree = panes([&terminal], false).next().unwrap();
        assert_eq!(tree.status, Status { state: State::Blocked, progress: Some(40) });
    }

    #[test]
    fn keeps_panes_in_input_order_and_aggregates_each_independently() {
        let done = terminal(json!([{"state": "done", "title": "First pane"}]));
        let working = terminal(json!([{"id": "worker", "state": "working", "progress": 70}]));
        let idle = terminal(json!([{"id": "quiet", "state": "idle"}]));
        let trees: Vec<_> = panes(vec![&done, &working, &idle], false).collect();
        assert_eq!(trees.len(), 3);
        assert_eq!(trees[0].root.unwrap().title.as_deref(), Some("First pane"));
        assert!(trees[0].children.is_empty());
        assert_eq!(trees[0].status, Status { state: State::Done, progress: None });
        assert!(trees[1].root.is_none());
        assert_eq!(trees[1].children[0].title, "worker");
        assert_eq!(trees[1].children[0].app, None);
        assert_eq!(trees[1].status, Status { state: State::Working, progress: Some(70) });
        assert!(trees[2].children.is_empty());
        assert_eq!(trees[2].status, Status::default());
    }
}
