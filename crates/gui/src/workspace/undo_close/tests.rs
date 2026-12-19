use serde_json::json;

use super::{UndoOutcome, group_message, undo_result};
use crate::closing::BulkKind;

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
