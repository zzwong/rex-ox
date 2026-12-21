use serde_json::json;

use super::*;

fn sample_view(rev: u64, active: &str, windows: Value) -> Value {
    json!({
        "revision": rev,
        "active_window_id": active,
        "windows": windows,
    })
}

#[test]
fn a_cached_tab_decides_each_pane_from_its_row() {
    use rex_core::block_view::View;
    let view = sample_view(
        1,
        "w",
        json!([{"window_id": "w", "layers": [{"blocks": [
            {"block_id": "new", "flavor": "org.example.pane", "ui": ["example-canvas", "terminal"]},
            {"block_id": "shell", "flavor": "com.superlogical.terminal.shell"},
            {"block_id": "canvas", "flavor": "org.example.canvas", "ui": ["example-canvas"]},
            {"block_id": "welcome", "flavor": "com.superlogical.onboarding.onboarding"},
        ]}]}]),
    );
    for (revision, terminals) in [(47, ["new"]), (41, ["shell"])] {
        let mut view = view.clone();
        rex_core::block_view::stamp_rows(&mut view, revision);
        let tab = parse_view_tabs(&view).2.remove(0);
        let found: Vec<_> = ["new", "shell", "canvas", "welcome"].into_iter().filter(|b| tab.is_terminal(b)).collect();
        assert_eq!(found, terminals, "r{revision}");
        assert_eq!(tab.interface("welcome").view(), View::Onboarding);
        let text = tab.interface("canvas").presentation(None).placeholder.unwrap();
        assert_eq!(text.contains("It offers the interface example-canvas."), revision == 47, "{text}");
    }
}

#[test]
fn a_cached_tab_ignores_host_drag_and_drop() {
    let rows = |members: bool| {
        let mut rows = json!([
            {"block_id": "far", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
            {"block_id": "browser", "flavor": "com.superlogical.fs.browser", "ui": ["terminal"]},
        ]);
        if members {
            rows[0]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
            rows[0]["drop"] = json!(["file", "directory"]);
            rows[1]["drag"] = json!(true);
            rows[1]["drop"] = json!(["file", "directory"]);
        }
        let mut view = sample_view(1, "w", json!([{"window_id": "w", "layers": [{"blocks": rows}]}]));
        rex_core::block_view::stamp_rows(&mut view, 52);
        parse_view_tabs(&view).2.remove(0)
    };
    let (plain, marked) = (rows(false), rows(true));
    for id in ["far", "browser"] {
        assert!(marked.is_terminal(id), "{id}");
        assert_eq!(marked.interface(id), plain.interface(id));
    }
}

#[test]
fn cached_tab_host_demand_uses_admitted_views() {
    let marked = |revision| {
        sample_view(
            revision,
            "w",
            json!([{"window_id":"w","layers":[{"blocks":[
                {"block_id":"remote", "host":"host-a"}, {"block_id":"local"}, {"block_id":"blank", "host":" "}
            ]}]}]),
        )
    };
    let plain = sample_view(3, "w", json!([{"window_id":"w","layers":[{"blocks":[{"block_id":"local"}]}]}]));
    let mut state = SidebarState::default();
    let epoch = state.epoch();
    assert!(!state.apply_view_result(epoch, "s", false, Ok(&marked(2))));
    assert!(state.cached_pane_hosts_demanded("shown"));
    assert!(!state.cached_pane_hosts_demanded("s"));
    let tab = state.cached_tab("s", "w").unwrap();
    assert_eq!(tab.host_ids.get("remote").map(String::as_str), Some("host-a"));
    assert_eq!(tab.host_ids.len(), 1);
    state.apply_other_session_event(
        "s",
        &json!({"type":"window_created","payload":{
            "window_id":"event-only", "focused_block_id":"remote", "host":"host-a"
        }}),
    );
    assert!(state.cached_tab("s", "event-only").unwrap().host_ids.is_empty());
    state.on_reconnect();
    assert!(!state.cached_pane_hosts_demanded("shown"));
    state.apply_view_result(epoch, "s", false, Ok(&marked(4)));
    assert!(!state.cached_pane_hosts_demanded("shown"));
    state.apply_view_result(state.epoch(), "s", false, Ok(&marked(1)));
    assert!(!state.cached_pane_hosts_demanded("shown"));
    state.snapshot_view("s", &marked(2), false);
    assert!(!state.cached_pane_hosts_demanded("shown"));
    state.apply_view_result(state.epoch(), "s", false, Ok(&plain));
    assert!(!state.cached_pane_hosts_demanded("shown"));
    state.snapshot_view("s", &marked(4), true);
    assert!(state.cached_pane_hosts_demanded("shown"));
    state.note_tab_transfer("s", 6);
    state.apply_view_result(state.epoch(), "s", false, Ok(&sample_view(5, "", json!([]))));
    assert!(state.cached_pane_hosts_demanded("shown"));
    state.apply_view_result(state.epoch(), "s", false, Ok(&sample_view(6, "", json!([]))));
    assert!(!state.cached_pane_hosts_demanded("shown"));
}

#[test]
fn a_cached_tab_uses_only_its_own_blocks_for_status() {
    use crate::activity::TabStatusMark;
    let view = sample_view(
        1,
        "work",
        json!([
            {"window_id": "work", "layers": [{"blocks": [{"block_id": "b1"}]}]},
            {"window_id": "done", "layers": [{"blocks": [{"block_id": "b2"}]}]}
        ]),
    );
    let mut sidebar = SidebarState::default();
    sidebar.snapshot_view("other-session", &view, true);
    let mut activity = Activity::default();
    activity.load("other-session", "b1", &json!({"records": [{"state": "working", "progress": 70}]}));
    activity.load("other-session", "b2", &json!({"records": [{"state": "done"}]}));
    let settings = Settings::default();
    let flags = TabFlags { muted: true, unread: false };
    let mark =
        |id| sidebar.cached_tab("other-session", id).unwrap().status(&activity, &settings, flags, None, |_| None).mark;
    assert_eq!(mark("work"), Some(TabStatusMark::Progress(70)));
    assert_eq!(mark("done"), Some(TabStatusMark::Done));
    assert!(sidebar.cached_tab("current-session", "done").is_none());
}

#[test]
fn parse_view_tabs_uses_window_label_then_focused_block_then_ordinal() {
    let view = sample_view(
        4,
        "w2",
        json!([
            {
                "window_id": "window:11111111-2222-3333-4444-aaaabbbbcccc",
                "label": "server",
                "focused_block_id": "block:b1",
                "layers": [{"kind": "tiled", "blocks": [{"block_id": "block:b1", "label": "pane-name"}]}]
            },
            {
                "window_id": "window:11111111-2222-3333-4444-ddddeeeeffff",
                "label": "Window eeeeffff",
                "focused_block_id": "block:b2",
                "layers": [{"kind": "tiled", "blocks": [{"block_id": "block:b2", "label": "logs"}]}]
            },
            {
                "window_id": "window:11111111-2222-3333-4444-000011112222",
                "label": "Window 11112222",
                "focused_block_id": "block:00000000aaaa1111",
                "layers": [{"kind": "tiled", "blocks": [{
                    "block_id": "block:00000000aaaa1111",
                    "label": "Block aaaa1111",
                    "flavor": "com.superlogical.terminal.shell"
                }]}]
            }
        ]),
    );
    let (rev, active, tabs) = parse_view_tabs(&view);
    assert_eq!(rev, 4);
    assert_eq!(active.as_deref(), Some("w2"));
    assert_eq!(tabs.len(), 3);
    assert_eq!(tabs[0].display_name(0), "server");
    assert_eq!(tabs[1].display_name(1), "logs");
    assert_eq!(tabs[2].display_name(2), "Tab 3");
    assert_eq!(tabs[0].blocks, vec!["block:b1".to_owned()]);
    assert_eq!(tabs[0].labels.get("block:b1").map(String::as_str), Some("pane-name"));
    assert!(tabs[2].labels.is_empty(), "Rex's own label for a block is no name");
}

#[test]
fn refresh_coalesces_to_one_in_flight_and_one_follow_up() {
    let mut s = SidebarState::default();
    let e = s.epoch();
    assert!(s.schedule_refresh("s1", 2));
    assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Loading));

    // Multiple newer revisions while in flight collapse into a single follow-up.
    assert!(!s.schedule_refresh("s1", 3));
    assert!(!s.schedule_refresh("s1", 5));

    let v2 = sample_view(2, "w1", json!([{"window_id": "w1", "label": "one"}]));
    assert!(s.apply_view_result(e, "s1", true, Ok(&v2)));

    // Follow-up is now in flight; another older revision skips scheduling.
    assert!(!s.schedule_refresh("s1", 4));

    let v5 = sample_view(5, "w1", json!([{"window_id": "w1", "label": "five"}]));
    assert!(!s.apply_view_result(e, "s1", true, Ok(&v5)));

    // Already at rev 5 -> rev 5 skips without spawning.
    assert!(!s.schedule_refresh("s1", 5));
    assert!(s.schedule_refresh("s1", 6));
}

#[test]
fn a_failed_read_does_not_swallow_a_confirmed_transfers_refresh() {
    let mut state = SidebarState::default();
    let epoch = state.epoch();
    assert!(state.schedule_refresh("s", 2));
    state.note_tab_transfer("s", 4);
    assert!(!state.schedule_refresh("s", 4));
    assert!(!state.apply_view_result(epoch, "s", false, Err("older hydration failed")));
    assert!(!state.apply_view_result(epoch, "s", false, Ok(&json!({"revision": 4, "windows": []}))));
    assert!(state.apply_view_result(epoch, "s", true, Err("older refresh failed")));
    assert!(!state.apply_view_result(epoch, "s", true, Err("follow-up failed")), "no retry loop");
}

#[test]
fn independent_view_keeps_a_queued_refresh_and_ignores_an_older_order() {
    let mut state = SidebarState::default();
    assert!(state.schedule_refresh("s", 2));
    assert!(!state.schedule_refresh("s", 4));
    let v3 = sample_view(3, "b", json!([{"window_id": "b"}, {"window_id": "a"}]));
    let v2 = sample_view(2, "a", json!([{"window_id": "a"}, {"window_id": "b"}]));
    state.cache_view("s", &v3);
    assert!(state.apply_view_result(state.epoch(), "s", true, Ok(&v2)));
    let Some(SessionTabsState::Loaded { revision, tabs, .. }) = state.tabs_of("s") else {
        panic!("the newer order should be cached");
    };
    assert_eq!(*revision, 3);
    assert_eq!(tabs[0].id, "b");
}

#[test]
fn reconnect_bumps_epoch_ignores_stale_results_and_keeps_collapsed() {
    let mut s = SidebarState::default();
    s.collapse("s1");
    let e0 = s.epoch();
    assert!(s.schedule_refresh("s1", u64::MAX));

    let e1 = s.on_reconnect();
    assert_ne!(e0, e1);
    assert!(s.is_collapsed("s1"));

    let stale = sample_view(1, "w1", json!([{"window_id": "w1", "label": "old"}]));
    assert!(!s.apply_view_result(e0, "s1", true, Ok(&stale)));
    assert_ne!(
        s.tabs_of("s1"),
        Some(&SessionTabsState::Loaded {
            revision: 1,
            active_window_id: Some("w1".into()),
            tabs: vec![CachedTab {
                id: "w1".into(),
                label: Some("old".into()),
                focused_block_id: None,
                blocks: Vec::new(),
                labels: BTreeMap::new(),
                host_ids: BTreeMap::new(),
                interfaces: BTreeMap::new(),
                titles: BTreeMap::new(),
            }]
        })
    );

    let fresh = sample_view(2, "w1", json!([{"window_id": "w1", "label": "fresh"}]));
    assert!(!s.apply_view_result(e1, "s1", false, Ok(&fresh)));
    assert_eq!(s.tab_count("s1"), Some(1));
}

#[test]
fn unavailable_preserved_until_retry_and_loaded_survives_errors() {
    let mut s = SidebarState::default();
    let e = s.epoch();
    s.mark_loading(&["s1".into(), "s2".into()]);

    assert!(!s.apply_view_result(e, "s1", false, Err("boom")));
    assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Unavailable("boom".into())));

    s.prepare_retry("s1");
    assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Loading));

    let v = sample_view(3, "w1", json!([{"window_id": "w1", "label": "ok"}]));
    assert!(!s.apply_view_result(e, "s2", false, Ok(&v)));
    assert!(!s.apply_view_result(e, "s2", true, Err("transient")));
    assert_eq!(s.tab_count("s2"), Some(1));

    // Lower revision does not regress loaded state.
    let older = sample_view(2, "w1", json!([]));
    assert!(!s.apply_view_result(e, "s2", true, Ok(&older)));
    assert_eq!(s.tab_count("s2"), Some(1));
}

#[test]
fn other_session_events_update_cached_tabs_immediately() {
    let mut s = SidebarState::default();
    let e = s.epoch();
    let v = sample_view(1, "w1", json!([{"window_id": "w1", "label": "one"}]));
    s.apply_view_result(e, "s1", false, Ok(&v));

    assert_eq!(
        s.apply_other_session_event(
            "s1",
            &json!({"type": "window_created", "payload": {"window_id": "w2", "label": "two", "focused_block_id": "b2"}})
        ),
        None
    );
    assert_eq!(s.tab_count("s1"), Some(2));
    let Some(SessionTabsState::Loaded { tabs, .. }) = s.tabs_of("s1") else { panic!("expected loaded") };
    assert_eq!(tabs[1].blocks, vec!["b2".to_owned()], "a new tab's icons come from its focused pane");

    assert_eq!(
        s.apply_other_session_event(
            "s1",
            &json!({"type": "window_label_changed", "payload": {"window_id": "w2", "label": "logs"}})
        ),
        None
    );
    assert_eq!(
        s.apply_other_session_event("s1", &json!({"type": "active_window_changed", "payload": {"window_id": "w2"}})),
        None
    );
    let Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) = s.tabs_of("s1") else {
        panic!("expected loaded")
    };
    assert_eq!(active_window_id.as_deref(), Some("w2"));
    assert_eq!(tabs[1].display_name(1), "logs");

    assert_eq!(
        s.apply_other_session_event("s1", &json!({"type": "window_closed", "payload": {"window_id": "w2"}})),
        None
    );
    let Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) = s.tabs_of("s1") else {
        panic!("expected loaded")
    };
    assert_eq!(active_window_id, &None);
    assert_eq!(tabs.len(), 1);

    assert_eq!(
        s.apply_other_session_event("s1", &json!({"type": "session_view_changed", "payload": {"revision": 9}})),
        Some(9)
    );
}

#[test]
fn collapse_helpers_and_retain_pruning() {
    let mut s = SidebarState::default();
    assert!(!s.is_collapsed("a"));
    assert!(s.toggle_collapsed("a"));
    assert!(s.is_collapsed("a"));
    assert!(!s.toggle_collapsed("a"));
    assert!(!s.is_collapsed("a"));

    s.collapse_others("b", ["a", "b", "c"]);
    assert!(s.is_collapsed("a"));
    assert!(!s.is_collapsed("b"));
    assert!(s.is_collapsed("c"));

    let live: HashSet<String> = ["a".into(), "b".into()].into_iter().collect();
    s.retain_sessions(&live, "b");
    assert!(s.is_collapsed("a"));
    assert!(!s.is_collapsed("c"));
    s.forget_session("a");
    assert!(!s.is_collapsed("a"));
}

fn tab_input(id: &str, index: usize, name: &str, is_active: bool) -> SidebarTabInput {
    SidebarTabInput { window_id: id.to_owned(), index, name: name.to_owned(), is_active, icons: vec![None] }
}

fn session_input(id: &str, name: &str, current: bool, tabs: Vec<SidebarTabInput>) -> SidebarSessionInput {
    SidebarSessionInput {
        id: id.to_owned(),
        name: name.to_owned(),
        current,
        leaving: false,
        status: SidebarSessionTabs::Loaded(tabs),
    }
}

#[test]
fn match_tab_prefers_tab_name_and_falls_back_to_session_plus_tab() {
    assert_eq!(match_tab("", "api", "logs"), Some(Vec::new()));
    assert_eq!(match_tab("  ", "api", "logs"), Some(Vec::new()));
    assert_eq!(match_tab("LOGS", "api", "app-logs"), Some(vec![4, 5, 6, 7]));
    // Session + tab fallback disambiguates "api logs" from "web logs" and translates positions to tab_name.
    assert_eq!(match_tab("api logs", "api", "logs"), Some(vec![0, 1, 2, 3]));
    assert_eq!(match_tab("api logs", "web", "logs"), None);
    // Matching only session name matches all of that session's tabs without stray highlights.
    assert_eq!(match_tab("web", "web", "vite"), Some(Vec::new()));
}

#[test]
fn build_tree_temporarily_reveals_collapsed_matches_without_mutating_collapse() {
    let mut s = SidebarState::default();
    s.collapse("s2");
    let inputs = vec![
        session_input("s1", "api", true, vec![tab_input("w1", 0, "server", true), tab_input("w2", 1, "logs", false)]),
        session_input("s2", "web", false, vec![tab_input("w3", 0, "vite", true), tab_input("w4", 1, "logs", false)]),
        session_input("s3", "ops", false, vec![tab_input("w5", 0, "deploy", true)]),
    ];

    // Unfiltered respects collapse state of s2.
    let tree = s.build_tree(&inputs);
    assert!(!tree.filtering);
    assert!(tree.sessions[1].collapsed);
    assert_eq!(tree.sessions[1].status, FilteredSessionStatus::Collapsed);
    assert_eq!(
        tree.navigable,
        vec![("s1".into(), "w1".into()), ("s1".into(), "w2".into()), ("s3".into(), "w5".into()),]
    );

    // Filtering reveals matching tab inside collapsed s2 and hides non-matching s3.
    s.set_filter_query("logs".into());
    let filtered = s.build_tree(&inputs);
    assert!(filtered.filtering);
    assert_eq!(filtered.sessions.len(), 2);
    assert!(!filtered.sessions[1].collapsed);
    assert_eq!(filtered.navigable, vec![("s1".into(), "w2".into()), ("s2".into(), "w4".into())]);
    assert!(s.is_collapsed("s2"), "filtering must not mutate user collapse state");

    // Clearing filter restores s2 collapsed state.
    s.clear_filter();
    let restored = s.build_tree(&inputs);
    assert!(!restored.filtering);
    assert!(restored.sessions[1].collapsed);
    assert_eq!(restored.sessions[1].status, FilteredSessionStatus::Collapsed);
}

#[test]
fn host_tree_uses_window_query_and_only_its_own_collapse_state() {
    let mut window = SidebarState::default();
    let mut remote = SidebarState::default();
    let input = [session_input("shared-id", "ops", false, vec![tab_input("w1", 0, "logs", true)])];

    window.collapse("shared-id");
    assert!(window.build_tree(&input).navigable.is_empty());
    assert_eq!(window.build_tree_for(&input, Some(&remote)).navigable.len(), 1);
    remote.collapse("shared-id");
    assert!(window.build_tree_for(&input, Some(&remote)).navigable.is_empty());
    assert_eq!(window.build_tree_for(&input, None).navigable.len(), 1);

    window.set_filter_query("logs".into());
    remote.set_filter_query("no match".into());
    let matches = window.build_tree_for(&input, Some(&remote));
    assert_eq!(matches.navigable, vec![("shared-id".into(), "w1".into())]);
    assert!(remote.is_collapsed("shared-id"));
}

#[test]
fn toggling_session_rows_only_folds_that_session_on_its_host() {
    let mut shown = SidebarState::default();
    let mut other = SidebarState::default();
    let sessions = [
        session_input("a", "Work", true, vec![tab_input("x", 0, "shell", true)]),
        session_input("b", "Logs", false, vec![tab_input("y", 0, "tail", true)]),
    ];
    shown.toggle_collapsed("a");
    other.toggle_collapsed("b");
    assert_eq!(shown.build_tree(&sessions).navigable, [("b".into(), "y".into())]);
    assert_eq!(shown.build_tree_for(&sessions, Some(&other)).navigable, [("a".into(), "x".into())]);
    shown.toggle_collapsed("a");
    assert_eq!(shown.build_tree(&sessions).navigable.len(), 2);
    assert!(other.is_collapsed("b"));
}

#[test]
fn host_folds_belong_to_the_window_and_survive_a_handoff() {
    let mut shown = SidebarState::default();
    assert!(!shown.is_host_collapsed("/unused-local"));
    assert!(shown.toggle_host_collapsed("/unused-local"));
    assert!(shown.is_host_collapsed("/unused-local"));
    assert!(!shown.toggle_host_collapsed("/unused-local"));
    assert!(!shown.is_host_collapsed("/unused-local"));

    // A host switch keeps the window's folds, as it keeps its filter.
    let mut incoming = SidebarState::default();
    shown.toggle_host_collapsed("/unused-local");
    shown.swap_filter(&mut incoming);
    assert!(incoming.is_host_collapsed("/unused-local"));
    assert!(!shown.is_host_collapsed("/unused-local"));
}

#[test]
fn host_handoff_moves_window_filter_and_cached_tabs_independently() {
    let mut outgoing = SidebarState::default();
    let mut incoming = SidebarState::default();
    outgoing.set_filter_query("logs".into());
    outgoing.select_filter_index(2);
    outgoing.filter_focused = true;
    outgoing.collapse("s1");
    outgoing.mark_loading(&["s1".into()]);
    incoming.collapse("s2");

    outgoing.swap_filter(&mut incoming);
    assert_eq!(outgoing.filter_query(), "");
    assert!(!outgoing.filter_focused);
    assert_eq!(outgoing.clamped_selection(3), Some(0));
    assert!(!outgoing.take_scroll_to_selected());
    assert_eq!(incoming.filter_query(), "logs");
    assert!(incoming.filter_focused);
    assert_eq!(incoming.clamped_selection(3), Some(2));
    assert!(incoming.take_scroll_to_selected());

    incoming.replace_tabs(outgoing.take_tabs());
    assert_eq!(incoming.tabs_of("s1"), Some(&SessionTabsState::Loading));
    assert_eq!(outgoing.tabs_of("s1"), None);
    assert!(outgoing.is_collapsed("s1"));
    assert!(!incoming.is_collapsed("s1"));
    assert!(incoming.is_collapsed("s2"));
}

#[test]
fn filter_counts_loading_unavailable_handles_empty_and_selection_wrapping() {
    let mut s = SidebarState::default();
    s.set_filter_query("logs".into());
    let inputs = vec![
        session_input("s1", "api", true, vec![tab_input("w1", 0, "logs", true)]),
        SidebarSessionInput {
            id: "s2".into(),
            name: "web".into(),
            current: false,
            leaving: false,
            status: SidebarSessionTabs::Loading,
        },
        SidebarSessionInput {
            id: "s3".into(),
            name: "ops".into(),
            current: false,
            leaving: false,
            status: SidebarSessionTabs::Unavailable("down".into()),
        },
    ];

    let tree = s.build_tree(&inputs);
    assert_eq!(tree.loading_sessions, 1);
    assert_eq!(tree.unavailable_sessions, 1);
    assert_eq!(tree.navigable.len(), 1);

    // No matches leaves empty sessions/navigable.
    s.set_filter_query("zzzz".into());
    let empty = s.build_tree(&inputs);
    assert!(empty.sessions.is_empty());
    assert!(empty.navigable.is_empty());
    assert_eq!(s.clamped_selection(0), None);

    // Wrapping selection and clamping on shrink.
    s.set_filter_query("a".into());
    s.move_selection(-1, 3);
    assert_eq!(s.clamped_selection(3), Some(2));
    s.move_selection(1, 3);
    assert_eq!(s.clamped_selection(3), Some(0));
    s.move_selection(2, 3);
    assert_eq!(s.clamped_selection(2), Some(1));

    // Reconnect preserves both collapsed state and filter query.
    s.collapse("s2");
    let _ = s.on_reconnect();
    assert!(s.is_collapsed("s2"));
    assert_eq!(s.filter_query(), "a");
}

#[test]
fn host_choices_list_all_online_or_the_checked_hosts() {
    let all = HostFilter::All;
    assert!(all.is_all());
    assert!(all.lists("/local", true) && all.lists("/remote", false));
    assert!(!HostFilter::Online.is_all());
    assert!(HostFilter::Online.lists("/local", true));
    assert!(!HostFilter::Online.lists("/remote", false));
    let only = HostFilter::Only(BTreeSet::from(["/remote".to_owned()]));
    assert!(!only.is_all());
    assert!(only.lists("/remote", false));
    assert!(!only.lists("/local", true));
}

#[test]
fn host_choice_survives_a_handoff_with_the_filter_and_folds() {
    let mut outgoing = SidebarState::default();
    let mut incoming = SidebarState::default();
    outgoing.set_host_filter(HostFilter::Online);
    outgoing.toggle_host_collapsed("/remote");
    outgoing.swap_filter(&mut incoming);
    assert_eq!(incoming.host_filter(), &HostFilter::Online);
    assert_eq!(outgoing.host_filter(), &HostFilter::All);
    assert!(incoming.is_host_collapsed("/remote"));
    assert!(!outgoing.is_host_collapsed("/remote"));
}
