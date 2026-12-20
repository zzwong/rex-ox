use serde_json::json;

use super::{UndoOutcome, group_message, undo_result};
use crate::{
    closing::BulkKind,
    workspace::{
        Ordered, ordered_queue,
        tests::{install_test_terminal_peer, show_test_snapshot, with_test_workspace},
    },
};

#[::core::prelude::v1::test]
fn undo_uses_the_session_in_the_reply_without_replaying_a_focus_change() {
    assert!(
        matches!(undo_result(Ok(json!({"session_id":"other"}))), UndoOutcome::Restored { session, tab: None } if session == "other")
    );
    assert!(matches!(
        undo_result(Ok(json!({"session_id":"other","window_id":"new","block_id":"pane"}))),
        UndoOutcome::RestoredPane { session, block } if session == "other" && block == "pane"
    ));
    assert!(matches!(undo_result(Ok(json!({}))), UndoOutcome::Failed(_)));
    assert!(matches!(
        undo_result(Ok(json!({"session_id":"other", "window_id":"tab"}))),
        UndoOutcome::Restored { tab: Some(tab), .. } if tab == "tab"
    ));
}

#[::core::prelude::v1::test]
fn a_bulk_undo_reports_one_counted_message() {
    assert_eq!(group_message(BulkKind::Tabs, 4, 4, false, None), ("Reopened 4 tabs".into(), false));
    assert_eq!(group_message(BulkKind::Panes, 4, 2, false, None), ("Reopened 2 of 4 panes".into(), false));
    assert_eq!(
        group_message(BulkKind::Tabs, 4, 2, true, None),
        ("Reopened 2 tabs. The server did not answer about the rest.".into(), true)
    );
    assert_eq!(
        group_message(BulkKind::Panes, 3, 0, false, Some("Undo Close: refused".into())),
        ("Undo Close: refused".into(), true)
    );
    assert_eq!(
        group_message(BulkKind::Tabs, 2, 1, false, Some("Undo Close: refused".into())),
        ("Reopened 1 tab. Undo Close: refused".into(), true)
    );
}

#[::core::prelude::v1::test]
fn undo_close_shows_one_counted_notice_for_a_group() {
    let name = "undo_close_shows_one_counted_notice_for_a_group";
    with_test_workspace(module_path!(), name, |workspace, app| {
        workspace
            .update(app, |ws, _, cx| {
                let outcome = UndoOutcome::Group {
                    kind: BulkKind::Tabs,
                    total: 4,
                    restored: (1..=2)
                        .map(|id| UndoOutcome::Restored { session: "fixture".into(), tab: Some(format!("tab-{id}")) })
                        .collect(),
                    unanswered: false,
                    failure: None,
                };
                ws.finish_undo_close(ws.navigation.wrapping_add(1), outcome, cx);
                let toast = ws.toast.as_ref().unwrap();
                assert_eq!(toast.text.as_ref(), "Reopened 2 of 4 tabs");
                assert!(!toast.danger);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn undo_close_records_the_current_tab_and_pane_as_its_origin() {
    with_test_workspace(
        module_path!(),
        "undo_close_records_the_current_tab_and_pane_as_its_origin",
        |workspace, app| {
            workspace
                .update(app, |ws, _, cx| {
                    let (_rt, _peer) = install_test_terminal_peer(ws);
                    let (tx, mut jobs) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    show_test_snapshot(
                        ws,
                        json!({
                            "session_id": "fixture",
                            "revision": 2,
                            "active_window_id": "w2",
                            "windows": [
                                {"window_id":"w1", "focused_block_id":"b1", "layers":[{"blocks":[{"block_id":"b1"}]}]},
                                {"window_id":"w2", "focused_block_id":"b2", "layers":[{"blocks":[{"block_id":"b2"}]}]},
                            ],
                        }),
                    );
                    ws.undo_close(cx);
                    let Ordered::UndoClose { origin, .. } = jobs.try_recv().expect("Undo Close was queued") else {
                        panic!("expected Undo Close");
                    };
                    assert_eq!(origin, Some(crate::history::Location::new("fixture", "w2", "b2")));
                })
                .unwrap();
        },
    );
}
