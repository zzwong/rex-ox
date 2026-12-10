use std::time::Duration;

use serde_json::json;

use super::*;
use crate::workspace::tests::{open_test_workspace, with_test_clipboard_workspace};

#[::core::prelude::v1::test]
fn the_mark_key_clears_a_marked_tab_and_marks_a_plain_one() {
    use crate::workspace::{MarkToggle, mark_toggle};
    assert_eq!(mark_toggle(true), MarkToggle::Clear, "the same key reads and unreads");
    assert_eq!(mark_toggle(false), MarkToggle::Mark);
}

fn tab_attention_view() -> Value {
    json!({"active_window_id": "front", "windows": [
        {"window_id": "front", "focused_block_id": "focused", "layers": [{"blocks": [{"block_id": "focused"}]}]},
        {"window_id": "back", "layers": [{"blocks": []}, {"blocks": [{"block_id": "floating"}]}]},
    ]})
}

#[::core::prelude::v1::test]
fn tab_attention_resolves_only_targets_in_the_current_view() {
    let view = tab_attention_view();
    let target = |window, block| attention_target(SessionView::of(&view), window, block, Some("back"));
    assert_eq!(target(None, None), Some("back"));
    assert_eq!(target(Some("back"), None), Some("back"));
    assert_eq!(target(None, Some("floating")), Some("back"));
    assert_eq!(target(Some("back"), Some("floating")), Some("back"));
    assert_eq!(target(Some("stale"), None), None);
    assert_eq!(target(None, Some("stale")), None);
    assert_eq!(target(Some("back"), Some("stale")), None);
    assert_eq!(target(Some("stale"), Some("floating")), None);
    assert_eq!(target(Some("front"), Some("floating")), None);
}

fn with_tab_attention(remove_report: bool, test: impl FnOnce(&mut ShownTabAttention, &std::path::Path)) {
    let dir = tempfile::Builder::new().prefix("rex-ox-tab-attention-").tempdir().unwrap();
    let path = dir.path().join("attention.json");
    let view = tab_attention_view();
    let mut activity = Activity::default();
    let done = json!({
        "id": "", "reason": "report", "record": {"state": "done", "updated_at": "2026-01-01T00:00:00Z"},
    });
    let arrival = activity.apply("s", "floating", "program_status_changed", &done).unwrap();
    let mut pending = PendingOutcomes::default();
    pending.note(arrival);
    if remove_report {
        let clear = json!({"ids": [""], "reason": "clear"});
        activity.apply("s", "floating", "program_status_removed", &clear);
    }
    let mut state = ShownTabAttention {
        view: SessionView::of(&view),
        session: "s",
        front: SessionView::of(&view).active_window_id(),
        window_active: true,
        settings: &crate::settings::Settings::default(),
        activity: &activity,
        outcomes: &mut HashMap::from([("back".into(), pending)]),
        store: &mut Store::at(Some(path.clone()), "/lab/server.sock"),
        hold: &mut UnreadHold::default(),
    };
    test(&mut state, &path);
    // Saves run on the store's writer thread and recreate the directory, so it must finish before `dir` is removed.
    state.store.wait_saved();
    assert_eq!(view, tab_attention_view());
}

#[::core::prelude::v1::test]
fn two_windows_edit_attention_without_blocking_the_app() {
    with_test_clipboard_workspace(module_path!(), "two_windows_edit_attention_without_blocking_the_app", |one, app| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let store = Store::at(Some(path.clone()), "activity-test");
        let two = app.update(|cx| {
            let rt = one.read(cx).unwrap().rt.clone();
            let two = open_test_workspace(&rt, cx);
            for handle in [one, two] {
                handle
                    .update(cx, |ws, _, _| {
                        crate::workspace::tests::show_test_session(ws, "s");
                        crate::workspace::tests::show_test_snapshot(ws, tab_attention_view());
                        ws.attention = store.clone();
                    })
                    .unwrap();
            }
            two
        });
        let mut lock = crate::attention::hold_test_lock(&path);
        let (heartbeat, wait) = std::sync::mpsc::channel();
        let watchdog = std::thread::spawn(move || {
            let responsive = wait.recv_timeout(Duration::from_secs(2)).is_ok();
            drop(lock.stdin.take());
            lock.wait().unwrap();
            responsive
        });
        app.update(|cx| {
            one.update(cx, |ws, _, _| ws.mark_unread(Some("back".into()))).unwrap();
            two.update(cx, |ws, _, cx| {
                assert!(ws.tab_flags("back").unread);
                ws.mark_tab_read("s", "back", cx);
                ws.toggle_mute(Some("back".into()), cx);
            })
            .unwrap();
            cx.defer(move |_| {
                let _ = heartbeat.send(());
            });
        });
        assert!(watchdog.join().unwrap(), "the app heartbeat waited on the lock fixture");
        assert_eq!(store.tab("s", "back"), TabFlags { unread: false, muted: true });
        store.wait_saved();
        assert_eq!(Store::persisted_at(&path, "activity-test").tab("s", "back"), store.tab("s", "back"));
    });
}

fn unread_command(window: Option<&str>, block: Option<&str>, unread: Option<bool>) -> Command {
    Command::TabUnread { window: window.map(str::to_owned), block: block.map(str::to_owned), unread }
}

#[::core::prelude::v1::test]
fn tab_attention_arguments_update_state_without_changing_focus() {
    with_tab_attention(false, |state, _| {
        let mute = |window: &str, value| Command::MuteTab { window: Some(window.into()), muted: Some(value) };
        for value in [true, true, false] {
            assert_eq!(state.command(mute("back", value)), Some(TabAttentionUpdate::Muted));
            assert_eq!(state.store.tab("s", "back").muted, value);
        }
        assert_eq!(state.command(mute("stale", true)), None);
        assert_eq!(state.command(unread_command(Some("stale"), None, Some(true))), None);
        assert_eq!(state.store.flagged_tabs("s").count(), 0);

        assert_eq!(state.command(unread_command(None, None, Some(true))), Some(TabAttentionUpdate::Marked));
        state.look_at("front");
        assert!(state.store.tab("s", "front").unread);
        state.hold.front(Some("back"));
        assert!(state.store.tab("s", "front").unread);
        state.look_at("front");
        assert!(!state.store.tab("s", "front").unread);

        let at = state.activity.terminals["floating"].newest_outcome().unwrap();
        assert_eq!(state.store.seen("s", "floating"), None);
        assert_eq!(
            state.command(unread_command(Some("back"), None, Some(false))),
            Some(TabAttentionUpdate::Read(vec!["floating".into()]))
        );
        assert!(!state.outcomes.contains_key("back"));
        assert_eq!(state.store.seen("s", "floating"), Some(at));
    });
}

#[::core::prelude::v1::test]
fn omitting_unread_clears_a_done_mark_but_not_an_already_seen_one() {
    for already_seen in [false, true] {
        with_tab_attention(false, |state, _| {
            let at = state.activity.terminals["floating"].newest_outcome().unwrap();
            if already_seen {
                state.store.see("s", "floating", at);
            }
            state.store.set_tab("s", "back", TabFlags { unread: false, muted: true });
            let expected = if already_seen {
                TabAttentionUpdate::Marked
            } else {
                TabAttentionUpdate::Read(vec!["floating".into()])
            };
            assert_eq!(state.command(unread_command(None, Some("floating"), None)), Some(expected));
            assert_eq!(state.store.tab("s", "back"), TabFlags { unread: already_seen, muted: true });
            assert_eq!(state.store.seen("s", "floating"), Some(at));
            assert_eq!(state.outcomes.contains_key("back"), already_seen);
            assert!(state.hold.clears("back"));
            if !already_seen {
                assert_eq!(
                    state.command(unread_command(None, Some("floating"), None)),
                    Some(TabAttentionUpdate::Marked)
                );
            }
        });
    }
}

#[::core::prelude::v1::test]
fn marking_read_persists_a_pending_outcome_after_its_report_disappears() {
    for unread in [Some(false), None] {
        with_tab_attention(true, |state, path| {
            let at = state.outcomes["back"].best(|_| true).unwrap().at.unwrap();
            assert!(state.activity.terminals.get("floating").and_then(|t| t.newest_outcome()).is_none());
            state.store.set_tab("s", "back", TabFlags { unread: unread.is_some(), muted: unread.is_some() });
            assert_eq!(state.store.seen("s", "floating"), None);
            assert_eq!(
                state.command(unread_command(None, Some("floating"), unread)),
                Some(TabAttentionUpdate::Read(vec!["floating".into()]))
            );
            assert!(!state.outcomes.contains_key("back"));
            state.store.wait_saved();
            let reopened = Store::persisted_at(path, "/lab/server.sock");
            assert_eq!(reopened.tab("s", "back"), TabFlags { unread: false, muted: unread.is_some() });
            assert_eq!(reopened.seen("s", "floating"), Some(at));
        });
    }
}
