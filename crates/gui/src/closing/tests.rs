use super::*;

#[::core::prelude::v1::test]
fn busy_requires_a_known_login_shell_and_empty_status() {
    let task = json!({"name":"bash","path":"/bin/bash","argv0":"-bash","pid":4});
    let process = json!({"foreground":task,"child":task});
    let empty = json!({"records":[]});
    assert_eq!(login_shell_pid(&process, &empty), Some(4));
    for status in [json!({}), json!({"records":null}), json!({"records":[{}]})] {
        assert_eq!(login_shell_pid(&process, &status), None);
    }
    for (field, value) in [("pid", json!(5)), ("argv0", json!("bash")), ("name", json!("sleep")), ("path", Value::Null)]
    {
        let mut changed = process.clone();
        changed["foreground"][field] = value;
        assert_eq!(login_shell_pid(&changed, &empty), None);
    }
    assert_eq!(login_shell_pid(&json!({}), &empty), None);
}

#[::core::prelude::v1::test]
fn busy_requires_one_tiled_shell_and_matching_inventory() {
    let shell = json!({"block_id":"a","flavor":"com.superlogical.terminal.shell","window_id":"t","placement":"placed"});
    let inventory = json!({"blocks":[shell]});
    let mut layout = view(3, vec![json!({"window_id":"t","layers":[{"kind":"tiled","blocks":[shell]}]})]);
    let payload = json!({"session_id":"work","window_id":"t","block_id":"a"});
    let target = |method, view: &Value, list: &Value| shell_target(method, &payload, view, list).map(str::to_owned);
    for method in ["block.close", "session.close_window"] {
        assert_eq!(target(method, &layout, &inventory).as_deref(), Some("a"));
        assert_eq!(target(method, &layout, &json!({})), None);
        assert_eq!(target(method, &layout, &json!({"blocks":[shell,{"block_id":"b","placement":"detached"}]})), None);
    }
    assert_eq!(target("session.destroy", &layout, &inventory), None);
    layout["windows"][0]["layers"][0]["kind"] = json!("floating");
    assert_eq!(target("block.close", &layout, &inventory), None);
    layout["windows"][0]["layers"][0]["kind"] = json!("tiled");
    layout["windows"][0]["layers"][0]["blocks"] = json!([shell, shell]);
    assert_eq!(target("session.close_window", &layout, &inventory), None);
}

fn view(revision: u64, windows: Vec<Value>) -> Value {
    json!({"session_id": "work", "revision": revision, "windows": windows})
}

fn tab(id: &str, panes: &[&str]) -> Value {
    let blocks: Vec<_> = panes.iter().map(|id| json!({"block_id": id})).collect();
    json!({"window_id": id, "layers": [{"blocks": blocks}]})
}

#[::core::prelude::v1::test]
fn only_an_adjacent_exit_of_the_sole_block_can_explain_an_empty_view() {
    let now = Instant::now();
    let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
    let keep = ImplicitEnd::new(LastTabClosing::KeepSession);
    let single = view(10, vec![tab("tab-a", &["pane-a"])]);
    let empty = view(11, vec![]);
    let mut ends = Ends::default();
    ends.typed("pane-a", now);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "a transfer isn't an exit");
    ends.child_exited("pane-b");
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None);
    ends.child_exited("pane-a");

    let two_tabs = view(9, vec![tab("tab-a", &["pane-a"]), tab("tab-b", &["pane-b"])]);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_tabs, now), None, "exit and transfer coalesced");
    let jumped = view(12, vec![]);
    assert_eq!(ends.cleanup_revision(&permit, "work", &jumped, &single, now), None, "a revision gap is ambiguous");
    let two_panes = view(10, vec![tab("tab-a", &["pane-a", "pane-b"])]);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_panes, now), None);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now + TYPED_WAIT), None);
    assert_eq!(ends.cleanup_revision(&keep, "work", &empty, &single, now), None);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), Some(11));
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "matched once");
}

#[::core::prelude::v1::test]
fn the_launched_command_ending_counts_without_typing() {
    let now = Instant::now();
    let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
    let keep = ImplicitEnd::new(LastTabClosing::KeepSession);
    let single = view(10, vec![tab("tab-a", &["pane-a"])]);
    let empty = view(11, vec![]);
    let mut ends = Ends::default();
    ends.launched("pane-a");
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now), None, "a transfer isn't an exit");
    ends.child_exited("pane-a");
    assert_eq!(ends.cleanup_revision(&keep, "work", &empty, &single, now), None);
    let two_panes = view(10, vec![tab("tab-a", &["pane-a", "pane-b"])]);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &two_panes, now), None);
    assert_eq!(ends.cleanup_revision(&permit, "work", &empty, &single, now + 10 * TYPED_WAIT), Some(11));
}

#[::core::prelude::v1::test]
fn another_panes_exit_is_not_credited_to_the_launched_pane() {
    let now = Instant::now();
    let permit = ImplicitEnd::new(LastTabClosing::CloseSession);
    let mut ends = Ends::default();
    ends.launched("pane-a");
    ends.typed("pane-b", now);
    ends.child_exited("pane-b");
    // pane-b is gone; moving the still-running pane-a away empties the session.
    let single = view(12, vec![tab("tab-a", &["pane-a"])]);
    assert_eq!(ends.cleanup_revision(&permit, "work", &view(13, vec![]), &single, now), None);
    ends.child_exited("pane-a");
    assert_eq!(ends.cleanup_revision(&permit, "work", &view(13, vec![]), &single, now), Some(13));
}

#[::core::prelude::v1::test]
fn close_session_only_asks_when_the_session_may_be_empty() {
    for tabs in [Some(0), None] {
        assert_eq!(close_question("work", tabs).as_deref(), Some("Close “work” and discard any held panes?"));
    }
    assert_eq!(close_question("work", Some(1)), None);
    assert_eq!(close_question("work", Some(3)), None);
}

#[::core::prelude::v1::test]
fn permanent_cleanup_requires_an_empty_block_inventory_as_well_as_the_same_empty_view() {
    assert!(no_live_blocks(&json!({"blocks":[]})));
    assert!(no_live_blocks(&json!({"blocks":null})));
    assert!(!no_live_blocks(&json!({})));
    assert!(!no_live_blocks(&json!({"blocks":[{"block_id":"helper","placement":"detached"}]})));
    assert_eq!(empty_revision(&view(2, vec![tab("restored", &["pane"])]), "work"), None);
    assert_ne!(empty_revision(&view(3, vec![]), "work"), Some(2));
}

#[::core::prelude::v1::test]
fn session_close_can_only_stand_in_for_the_exact_last_target() {
    let pane = json!({"session_id":"work", "block_id":"left"});
    let window = json!({"session_id":"work", "window_id":"a"});
    let sole = view(1, vec![tab("a", &["left"])]);
    let split = view(2, vec![tab("a", &["left", "right"])]);
    let peer = view(2, vec![tab("a", &["left"]), tab("b", &["right"])]);
    let replaced = view(2, vec![tab("b", &["left"])]);
    assert_eq!(sole_target_tab(&sole, "block.close", &pane), Some("a"));
    assert_eq!(sole_target_tab(&split, "block.close", &pane), None);
    assert_eq!(sole_target_tab(&split, "session.close_window", &window), Some("a"));
    assert_eq!(sole_target_tab(&peer, "session.close_window", &window), None);
    assert_eq!(sole_target_tab(&replaced, "session.close_window", &window), None);
    assert_ne!(sole_target_tab(&replaced, "block.close", &pane), sole_target_tab(&sole, "block.close", &pane));
}

#[::core::prelude::v1::test]
fn queued_closes_preserve_the_original_target_and_connection() {
    for (method, key) in [("block.close", "block_id"), ("session.close_window", "window_id")] {
        let close = UndoableClose::new(
            method,
            json!({"session_id": "work", (key): "target"}),
            4,
            ImplicitEnd::new(LastTabClosing::KeepSession),
        );
        assert_eq!(close.method, method);
        assert_eq!(close.connection, 4);
        assert_eq!(close.payload, json!({"session_id": "work", (key): "target"}));
    }
    let session = UndoableClose::session(json!({"session_id": "work"}), 4, true);
    assert_eq!(session.method, "session.destroy");
    assert_eq!(session.connection, 4);
    assert!(session.empty_confirmed);
    assert_eq!(session.payload, json!({"session_id": "work"}));
}
