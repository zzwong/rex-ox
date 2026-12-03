use super::{cycle, move_session_payload, move_tab_payload};
use serde_json::json;

#[::core::prelude::v1::test]
fn tabs_move_one_place_and_stop_at_the_ends() {
    let s = json!("s");
    let ids = ["a", "b", "c"];
    assert_eq!(move_tab_payload(&ids, 0, true, &s).unwrap()["before_window_id"], "c");
    // Forward from the second-to-last goes to the end, which names no window.
    let to_end = move_tab_payload(&ids, 1, true, &s).unwrap();
    assert_eq!(to_end["window_id"], "b");
    assert!(to_end.get("before_window_id").is_none());
    assert_eq!(move_tab_payload(&ids, 2, true, &s), None);
    assert_eq!(move_tab_payload(&ids, 2, false, &s).unwrap()["before_window_id"], "b");
    assert_eq!(move_tab_payload(&ids, 0, false, &s), None);
}

/// A move names the session it goes before, and the last place names
/// none, which the server reads as the end.
#[::core::prelude::v1::test]
fn sessions_move_one_place_and_stop_at_the_ends() {
    let ids = ["a", "b", "c"];
    assert_eq!(move_session_payload(&ids, "a", true), Some(json!({"session_id": "a", "before_session_id": "c"})));
    assert_eq!(move_session_payload(&ids, "a", false), None, "the first session can't go up");
    assert_eq!(move_session_payload(&ids, "b", false), Some(json!({"session_id": "b", "before_session_id": "a"})));
    let to_end = move_session_payload(&ids, "b", true).expect("a move");
    assert_eq!(to_end["session_id"], "b");
    assert!(to_end.get("before_session_id").is_none(), "the end is a move with nothing before it");
    assert_eq!(move_session_payload(&ids, "c", true), None, "the last session can't go down");
    assert_eq!(move_session_payload(&["a"], "a", true), None);
    assert_eq!(move_session_payload(&ids, "gone", true), None, "a session the list doesn't have");
}

#[::core::prelude::v1::test]
fn sessions_cycle_around_the_list() {
    let ids = ["a", "b", "c"];
    assert_eq!(cycle(&ids, "c", true), Some("a"));
    assert_eq!(cycle(&ids, "a", false), Some("c"));
    assert_eq!(cycle(&["a"], "a", true), None);
    assert_eq!(cycle(&ids, "z", true), None);
}
