use super::*;

/// The limit is per pane, so each pane's event must key it by its own
/// block ID and by nothing in the event's payload.
#[test]
fn each_pane_keys_the_notification_limit_by_its_own_block() {
    let event = |block: Option<&str>| {
        let mut ev = json!({
            "name": "desktop_notification",
            "payload": {"title": "Build", "body": "done"},
        });
        if let Some(block) = block {
            ev["block_id"] = json!(block);
        }
        ev
    };
    assert_eq!(desktop_notification(&event(Some("b1"))), ("b1", "Build", "done"));
    assert_eq!(desktop_notification(&event(Some("b2"))).0, "b2");
    assert_eq!(desktop_notification(&event(None)).0, "");
}
