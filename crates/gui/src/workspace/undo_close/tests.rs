use serde_json::json;

use super::UndoOutcome;
use crate::{
    closing::BulkKind,
    workspace::{
        Ordered, ordered_queue,
        tests::{install_test_terminal_peer, show_test_snapshot, with_test_workspace},
    },
};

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
