use serde_json::json;

use super::{UndoOutcome, undo_result};

#[::core::prelude::v1::test]
fn undo_uses_the_session_in_the_reply_without_replaying_a_focus_change() {
    for reply in [json!({"session_id":"other"}), json!({"session_id":"other","window_id":"new","block_id":"pane"})] {
        assert!(matches!(undo_result(Ok(reply)), UndoOutcome::Restored(session) if session == "other"));
    }
    assert!(matches!(undo_result(Ok(json!({}))), UndoOutcome::Failed(_)));
}
