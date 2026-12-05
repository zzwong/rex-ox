use serde_json::json;

use super::{UndoOutcome, undo_result};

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
