use serde_json::json;

use super::*;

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
fn bulk_undo_counts_completed_members_and_consumes_the_batch() {
    let mut issuer = CloseBatchIssuer::default();
    let batch = issuer.issue("lab", CloseOthers { tab: "tab-a".into(), pane: None });
    for completed in 0..=2 {
        let mut history = CloseHistory::default();
        for member in 0..3 {
            history.record_close(Some(batch.clone()), member < completed);
        }
        let undo = history.take_undo(None);
        assert_eq!(undo.attempts(), completed.max(1));
        assert_eq!(history.take_undo(None).attempts(), 1);
    }
}

#[::core::prelude::v1::test]
fn bulk_undo_returns_to_the_undo_pane_after_a_partial_failure() {
    let mut history = CloseHistory::default();
    let batch =
        CloseBatchIssuer::default().issue("lab", CloseOthers { tab: "tab-a".into(), pane: Some("keep".into()) });
    history.record_close(Some(batch.clone()), true);
    history.record_close(Some(batch), true);
    let mut undo = history.take_undo(Some(Location::new("lab", "tab-a", "later")));
    assert!(undo.accept(Ok(json!({"session_id": "lab", "block_id": "returned"}))));
    assert!(!undo.accept(Err(anyhow::anyhow!("refused"))));
    let UndoFinish { focus, outcome, .. } = undo.finish();
    let (session, request) = focus.expect("partial failure can still return focus");
    assert_eq!(request.method(), "session.focus_block");
    assert_eq!(request.payload(&session), json!({"session_id": "lab", "block_id": "later"}));
    assert!(
        matches!(outcome, Some(UndoOutcome::Group { total: 2, restored, unanswered: false, failure: Some(error), .. })
        if restored.len() == 1 && error == "Undo Close: refused")
    );
}
